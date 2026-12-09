//! Skill trees on disk: scaffold, hash, copy.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::migrate::MigrateAction as MigratePlanAction;
use crate::{Result, SkillzError};

/// True if `path` resolves to a directory (follows symlinks).
///
/// Prefer this over [`std::fs::DirEntry::file_type`] + `is_dir()`, which is
/// **false** for symlink→dir and silently skips tool-installed skills that are
/// symlinks into another tree (e.g. `~/.agents/skills/terminal-browser` → …).
pub fn resolves_to_dir(path: &Path) -> bool {
    path.is_dir()
}

/// Recorded Lock for one Installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationLock {
    pub library: String,
    pub entry_kind: EntryKind,
    /// Empty for Local authored / Local+source (no content-hash Drift).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Library revision (Branch Lock or main); optional for simple Owned pins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    /// Non-main Library branch when using a Branch Lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Overlay Fork provenance: original Library name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_from_library: Option<String>,
    /// Overlay Fork provenance: original Catalog Entry / source identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_from_entry: Option<String>,
    /// When add, update, or publish last wrote this Lock (RFC3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_at: Option<String>,
}

/// RFC3339 timestamp for a fresh Lock write (`add` / `update` / `publish`).
pub fn lock_write_timestamp() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("RFC3339 format")
}

/// Set [`InstallationLock::locked_at`] to the current write time.
pub fn stamp_lock_write_time(install: &mut InstallationLock) {
    install.locked_at = Some(lock_write_timestamp());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Owned,
    Upstream,
    /// Scope-only membership (not a Library Catalog Entry). Authored Local has no
    /// content hash; Local + source stores provenance/pin without Library linkage.
    Local,
}

/// Sentinel `InstallationLock.library` value for [`EntryKind::Local`] membership.
pub const LOCAL_LIBRARY: &str = "local";

/// Why a skill is considered Drift.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriftReason {
    Unlocked,
    MissingFiles,
    HashMismatch { locked: String, actual: String },
    /// Branch Lock rev is not yet an ancestor of Library main (review in flight).
    PendingReview {
        library: String,
        branch: String,
        rev: String,
    },
    /// Lock rev will never become an ancestor of main (squash/rebase-merge fallout).
    SquashFallout {
        library: String,
        rev: String,
        recovery: String,
    },
    /// Installation still matches the Lock while Library main has a newer Catalog revision.
    StaleLock { library: String },
    /// Tool-Provided: Installation matches the Lock but PATH probes a different tool version.
    ToolCurrency { locked: String, probed: String },
    /// Tool-Provided: Installation matches the Lock but the PATH version probe failed.
    ToolCurrencyProbeUnavailable { locked: String },
}

/// Suggested Catalog Entry for an unlocked Installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSuggestion {
    pub library: String,
    pub kind: EntryKind,
    /// `Some(true)` if every file matches the Library Owned tree; `None` if
    /// comparison was not possible (e.g. Upstream reference with no local tree).
    pub exact_match: Option<bool>,
}

impl CatalogSuggestion {
    pub fn label(&self) -> String {
        let kind = match self.kind {
            EntryKind::Owned => "owned",
            EntryKind::Upstream => "upstream",
            EntryKind::Local => "local",
        };
        let match_label = match self.exact_match {
            Some(true) => "exact",
            Some(false) => "differs",
            None => "uncompared",
        };
        format!("{} ({kind}, {match_label})", self.library)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriftItem {
    pub name: String,
    pub reason: DriftReason,
    pub suggestion: Option<CatalogSuggestion>,
}

impl DriftReason {
    pub fn label(&self) -> &'static str {
        match self {
            DriftReason::Unlocked => "unlocked",
            DriftReason::MissingFiles => "missing files",
            DriftReason::HashMismatch { .. } => "hash mismatch",
            DriftReason::PendingReview { .. } => "pending review",
            DriftReason::SquashFallout { .. } => "squash fallout",
            DriftReason::StaleLock { .. } => "stale lock",
            DriftReason::ToolCurrency { .. } => "tool currency",
            DriftReason::ToolCurrencyProbeUnavailable { .. } => "tool currency (probe unavailable)",
        }
    }

    /// Soft statuses that must not fail `drift --check`.
    pub fn fails_check(&self) -> bool {
        !matches!(
            self,
            DriftReason::PendingReview { .. }
                | DriftReason::SquashFallout { .. }
                | DriftReason::StaleLock { .. }
                | DriftReason::ToolCurrency { .. }
                | DriftReason::ToolCurrencyProbeUnavailable { .. }
        )
    }
}

/// Planned / applied action for an interactive Drift review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriftAction {
    Skip,
    /// Project → Library (`publish`).
    Publish,
    /// Link on-disk skill to Catalog (`add --attach`).
    Attach,
    /// Library → Project refresh (`update`).
    Update,
    Remove,
    /// Apply a migrate-plan action (`m` submenu in drift `-i`).
    Migrate(MigratePlanAction),
}

impl DriftAction {
    pub fn label(&self) -> String {
        match self {
            DriftAction::Skip => "skip".into(),
            DriftAction::Publish => "publish".into(),
            DriftAction::Attach => "add --attach".into(),
            DriftAction::Update => "update".into(),
            DriftAction::Remove => "remove".into(),
            DriftAction::Migrate(action) => format!("migrate: {}", action.label()),
        }
    }

    pub fn next(&self) -> Self {
        match self {
            DriftAction::Skip => DriftAction::Publish,
            DriftAction::Publish => DriftAction::Attach,
            DriftAction::Attach => DriftAction::Update,
            DriftAction::Update => DriftAction::Remove,
            DriftAction::Remove => DriftAction::Skip,
            DriftAction::Migrate(_) => DriftAction::Publish,
        }
    }

    pub fn prev(&self) -> Self {
        match self {
            DriftAction::Skip => DriftAction::Remove,
            DriftAction::Publish => DriftAction::Skip,
            DriftAction::Attach => DriftAction::Publish,
            DriftAction::Update => DriftAction::Attach,
            DriftAction::Remove => DriftAction::Update,
            DriftAction::Migrate(_) => DriftAction::Remove,
        }
    }
}

pub fn skill_dir(skills_root: &Path, name: &str) -> PathBuf {
    skills_root.join(name)
}

pub fn validate_skill_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(SkillzError::Message("skill name must not be empty".into()));
    }
    if name
        .chars()
        .any(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    {
        return Err(SkillzError::Message(format!(
            "invalid skill name `{name}` (use letters, digits, `-`, `_`)"
        )));
    }
    Ok(())
}

/// Scaffold an Owned-ready skill under `skills_root/name/`.
pub fn scaffold_skill(skills_root: &Path, name: &str, tags: &[String]) -> Result<PathBuf> {
    validate_skill_name(name)?;
    let dir = skill_dir(skills_root, name);
    if dir.exists() {
        return Err(SkillzError::Message(format!(
            "skill already exists at {}",
            dir.display()
        )));
    }
    fs::create_dir_all(&dir).map_err(|e| {
        SkillzError::Message(format!("failed to create {}: {e}", dir.display()))
    })?;
    let tags_line = if tags.is_empty() {
        String::new()
    } else {
        format!(
            "tags: [{}]\n",
            tags.iter()
                .map(|t| format!("\"{t}\""))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let body = format!(
        r#"---
name: {name}
description: TODO — describe this skill
{tags_line}---

# {name}

Describe what this skill does and when to use it.
"#
    );
    let skill_md = dir.join("SKILL.md");
    fs::write(&skill_md, body).map_err(|e| {
        SkillzError::Message(format!("failed to write {}: {e}", skill_md.display()))
    })?;
    Ok(dir)
}

/// SHA-256 hex digest of all files under a skill directory (stable path order).
pub fn content_hash(skill_path: &Path) -> Result<String> {
    if !skill_path.is_dir() {
        return Err(SkillzError::Message(format!(
            "skill path is not a directory: {}",
            skill_path.display()
        )));
    }
    let mut files = list_files_recursive(skill_path)?;
    files.sort();
    let mut hasher = Sha256::new();
    for rel in &files {
        let abs = skill_path.join(rel);
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        let bytes = fs::read(&abs).map_err(|e| {
            SkillzError::Message(format!("failed to read {}: {e}", abs.display()))
        })?;
        hasher.update(&bytes);
        hasher.update([0u8]);
    }
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

/// Newest file mtime under a skill directory, RFC3339 UTC when available.
pub fn newest_mtime_rfc3339(skill_path: &Path) -> Option<String> {
    let files = list_files_recursive(skill_path).ok()?;
    let mut newest: Option<std::time::SystemTime> = None;
    for rel in files {
        let abs = skill_path.join(rel);
        let meta = fs::metadata(&abs).ok()?;
        let mtime = meta.modified().ok()?;
        newest = Some(match newest {
            Some(n) if mtime > n => mtime,
            Some(n) => n,
            None => mtime,
        });
    }
    newest.and_then(|t| {
        let dur = t.duration_since(std::time::UNIX_EPOCH).ok()?;
        let dt = OffsetDateTime::from_unix_timestamp(dur.as_secs() as i64).ok()?;
        dt.format(&Rfc3339).ok()
    })
}

/// Copy a skill tree into a Library Owned Entry path.
pub fn copy_skill_tree(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        fs::remove_dir_all(to).map_err(|e| {
            SkillzError::Message(format!("failed to replace {}: {e}", to.display()))
        })?;
    }
    fs::create_dir_all(to).map_err(|e| {
        SkillzError::Message(format!("failed to create {}: {e}", to.display()))
    })?;
    let files = list_files_recursive(from)?;
    for rel in files {
        let src = from.join(&rel);
        let dst = to.join(&rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                SkillzError::Message(format!(
                    "failed to create {}: {e}",
                    parent.display()
                ))
            })?;
        }
        fs::copy(&src, &dst).map_err(|e| {
            SkillzError::Message(format!(
                "failed to copy {} → {}: {e}",
                src.display(),
                dst.display()
            ))
        })?;
    }
    Ok(())
}

/// Relative file paths under a skill tree (stable order).
pub fn list_files_for_diff(root: &Path) -> Result<Vec<String>> {
    list_files_recursive(root)
}

fn list_files_recursive(root: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    list_files_inner(root, root, &mut out)?;
    Ok(out)
}

fn list_files_inner(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    let entries = fs::read_dir(dir).map_err(|e| {
        SkillzError::Message(format!("failed to read {}: {e}", dir.display()))
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            SkillzError::Message(format!("failed to read {}: {e}", dir.display()))
        })?;
        let path = entry.path();
        let ft = entry.file_type().map_err(|e| {
            SkillzError::Message(format!("failed to stat {}: {e}", path.display()))
        })?;
        if ft.is_dir() {
            list_files_inner(root, &path, out)?;
        } else if ft.is_file() {
            let rel = path.strip_prefix(root).map_err(|_| {
                SkillzError::Message(format!(
                    "path {} is not under {}",
                    path.display(),
                    root.display()
                ))
            })?;
            let rel = rel.to_string_lossy().replace('\\', "/");
            // Sidecar used by fetch → libcommit; not part of skill content.
            if rel == ".skillz-source" || rel.ends_with("/.skillz-source") {
                continue;
            }
            out.push(rel);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_changes_with_content() {
        let root = tempfile::tempdir().unwrap();
        let skill = root.path().join("demo");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "hello").unwrap();
        let h1 = content_hash(&skill).unwrap();
        let h2 = content_hash(&skill).unwrap();
        assert_eq!(h1, h2);
        assert!(h1.starts_with("sha256:"));
        fs::write(skill.join("SKILL.md"), "hello!").unwrap();
        assert_ne!(h1, content_hash(&skill).unwrap());
    }

    #[test]
    fn installation_lock_loads_without_locked_at() {
        let text = r#"
library = "personal"
entry_kind = "owned"
content_hash = "sha256:abc"
"#;
        let lock: InstallationLock = toml::from_str(text).unwrap();
        assert_eq!(lock.library, "personal");
        assert_eq!(lock.entry_kind, EntryKind::Owned);
        assert!(lock.locked_at.is_none());
    }

    #[test]
    fn lock_write_timestamp_is_rfc3339() {
        let ts = lock_write_timestamp();
        OffsetDateTime::parse(&ts, &Rfc3339).expect("locked_at must parse as RFC3339");
    }

    #[cfg(unix)]
    #[test]
    fn resolves_to_dir_follows_symlink_to_directory() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("real-skill");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("SKILL.md"), "---\nname: real-skill\n---\n").unwrap();
        let link = root.path().join("linked-skill");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(resolves_to_dir(&link));
        assert_eq!(
            content_hash(&link).unwrap(),
            content_hash(&target).unwrap()
        );
    }
}
