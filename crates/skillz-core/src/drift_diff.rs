//! Read-only `drift diff` examine for Managed Installations.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tempfile::TempDir;

use crate::fetch;
use crate::library::{LibraryMeta, SKILLS_DIR};
use crate::skill::{
    self, CatalogSuggestion, DriftItem, DriftReason, EntryKind, InstallationLock,
};
use crate::source::{CmdSource, GithubSource};
use crate::tree_diff::{self, DiffStat};
use crate::vcs_ops;
use crate::{App, Result, SkillzError};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DriftDiffVersions {
    pub lock_hash: Option<String>,
    pub lock_rev: Option<String>,
    pub installed_hash: Option<String>,
    pub catalog_main_rev: Option<String>,
    pub catalog_main_matches_lock: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probed_tool_rev: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DriftDiffDates {
    pub lock_rev_commit: Option<String>,
    pub library_main_commit: Option<String>,
    pub installation_last_touched: Option<String>,
    pub locked_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DriftDiffSection {
    pub label: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stat: Option<DiffStat>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DriftDiffReport {
    pub name: String,
    pub reason: String,
    pub entry_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub versions: DriftDiffVersions,
    pub dates: DriftDiffDates,
    pub sections: Vec<DriftDiffSection>,
}

impl DriftDiffReport {
    pub fn render_text(&self) -> String {
        let mut out = format!("=== {} ({}) ===\n", self.name, self.reason);
        if let Some(note) = &self.note {
            out.push_str(note);
            out.push('\n');
        }
        if let Some(kind) = &self.entry_kind {
            out.push_str(&format!("Entry kind: {kind}\n"));
        }
        out.push_str("Versions:\n");
        out.push_str(&format!(
            "  Lock hash: {}\n",
            self.versions.lock_hash.as_deref().unwrap_or("—")
        ));
        out.push_str(&format!(
            "  Lock rev: {}\n",
            self.versions.lock_rev.as_deref().unwrap_or("—")
        ));
        out.push_str(&format!(
            "  Installed hash: {}\n",
            self.versions.installed_hash.as_deref().unwrap_or("—")
        ));
        if let Some(r) = &self.versions.catalog_main_rev {
            out.push_str(&format!("  Catalog main: {r}\n"));
        }
        if let Some(m) = self.versions.catalog_main_matches_lock {
            out.push_str(&format!(
                "  Catalog tree matches Lock hash: {}\n",
                if m { "yes" } else { "no" }
            ));
        }
        if let Some(r) = &self.versions.probed_tool_rev {
            out.push_str(&format!("  Probed tool: {r}\n"));
        }
        out.push_str("Dates:\n");
        push_date_line(&mut out, "  lock rev commit", &self.dates.lock_rev_commit);
        push_date_line(&mut out, "  library main commit", &self.dates.library_main_commit);
        push_date_line(
            &mut out,
            "  installation last touched",
            &self.dates.installation_last_touched,
        );
        push_date_line(&mut out, "  locked at", &self.dates.locked_at);
        for sec in &self.sections {
            out.push_str(&format!("\n--- {} ---\n", sec.label));
            out.push_str(&sec.body);
            if !sec.body.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }
}

fn push_date_line(out: &mut String, label: &str, value: &Option<String>) {
    match value {
        Some(v) => out.push_str(&format!("{label}: {v}\n")),
        None => out.push_str(&format!("{label}: —\n")),
    }
}

impl App {
    /// Names to examine: empty means every item in the current drift report.
    pub fn drift_diff_reports(
        &self,
        names: &[String],
        full_patch: bool,
    ) -> Result<Vec<DriftDiffReport>> {
        let items = self.detect_drift()?;
        let targets: Vec<&DriftItem> = if names.is_empty() {
            items.iter().collect()
        } else {
            let set: BTreeSet<&str> = names.iter().map(|s| s.as_str()).collect();
            let found: Vec<_> = items.iter().filter(|i| set.contains(i.name.as_str())).collect();
            if found.len() != set.len() {
                for n in names {
                    if !items.iter().any(|i| &i.name == n) {
                        return Err(SkillzError::Message(format!(
                            "`{n}` is not in the current drift report"
                        )));
                    }
                }
            }
            found
        };
        let lock = self.load_scope_lock()?;
        let config = self.load_scope_config()?;
        let skills_root = self.scope_skills_root(&config);
        let mut out = Vec::new();
        for item in targets {
            let install = lock.installations.get(&item.name);
            out.push(self.examine_drift_item(item, install, &skills_root, full_patch)?);
        }
        Ok(out)
    }

    pub fn drift_diff_text(&self, names: &[String], full_patch: bool) -> Result<String> {
        let reports = self.drift_diff_reports(names, full_patch)?;
        Ok(reports
            .iter()
            .map(DriftDiffReport::render_text)
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn examine_drift_item(
        &self,
        item: &DriftItem,
        install: Option<&InstallationLock>,
        skills_root: &Path,
        full_patch: bool,
    ) -> Result<DriftDiffReport> {
        let install_path = skill::skill_dir(skills_root, &item.name);
        let reason = item.reason.label().to_string();
        match &item.reason {
            DriftReason::Unlocked => self.examine_unlocked(&item.name, &install_path, item, full_patch),
            DriftReason::MissingFiles => match install.map(|i| i.entry_kind) {
                Some(EntryKind::Upstream) => {
                    self.examine_missing_upstream(&item.name, install, full_patch)
                }
                _ => self.examine_missing_owned(&item.name, install, full_patch),
            },
            DriftReason::HashMismatch { .. } => {
                let rec = install.ok_or_else(|| {
                    SkillzError::Message(format!("no Lock for `{}`", item.name))
                })?;
                match rec.entry_kind {
                    EntryKind::Owned => self.examine_owned_hash_mismatch(
                        &item.name,
                        &install_path,
                        rec,
                        &reason,
                        full_patch,
                    ),
                    EntryKind::Upstream => self.examine_upstream_hash_mismatch(
                        &item.name,
                        &install_path,
                        rec,
                        &reason,
                        full_patch,
                    ),
                    kind => Ok(unsupported_kind_report(&item.name, &reason, kind)),
                }
            }
            DriftReason::StaleLock { .. } => {
                let rec = install.ok_or_else(|| {
                    SkillzError::Message(format!("no Lock for `{}`", item.name))
                })?;
                match rec.entry_kind {
                    EntryKind::Owned => self.examine_owned_update_preview(
                        item,
                        &install_path,
                        rec,
                        &reason,
                        full_patch,
                    ),
                    EntryKind::Upstream if rec
                        .source
                        .as_deref()
                        .is_some_and(|s| s.starts_with("github:")) => {
                        self.examine_upstream_update_preview(
                            item,
                            &install_path,
                            rec,
                            &reason,
                            full_patch,
                        )
                    }
                    kind => Ok(unsupported_kind_report(&item.name, &reason, kind)),
                }
            }
            DriftReason::PendingReview { .. } | DriftReason::SquashFallout { .. } => {
                let rec = install.ok_or_else(|| {
                    SkillzError::Message(format!("no Lock for `{}`", item.name))
                })?;
                match rec.entry_kind {
                    EntryKind::Owned => self.examine_owned_update_preview(
                        item,
                        &install_path,
                        rec,
                        &reason,
                        full_patch,
                    ),
                    EntryKind::Upstream if rec
                        .source
                        .as_deref()
                        .is_some_and(|s| s.starts_with("github:")) => {
                        self.examine_upstream_update_preview(
                            item,
                            &install_path,
                            rec,
                            &reason,
                            full_patch,
                        )
                    }
                    _ => Ok(stub_soft_report(&item.name, &reason, install)),
                }
            }
            DriftReason::ToolCurrency { locked, probed } => {
                let rec = install.ok_or_else(|| {
                    SkillzError::Message(format!("no Lock for `{}`", item.name))
                })?;
                self.examine_upstream_cmd_provided(
                    &item.name,
                    &install_path,
                    rec,
                    &reason,
                    full_patch,
                    Some((locked.as_str(), Some(probed.as_str()))),
                )
            }
            DriftReason::ToolCurrencyProbeUnavailable { locked } => {
                let rec = install.ok_or_else(|| {
                    SkillzError::Message(format!("no Lock for `{}`", item.name))
                })?;
                self.examine_upstream_cmd_provided(
                    &item.name,
                    &install_path,
                    rec,
                    &reason,
                    full_patch,
                    Some((locked.as_str(), None)),
                )
            }
        }
    }

    fn examine_owned_update_preview(
        &self,
        item: &DriftItem,
        install_path: &Path,
        rec: &InstallationLock,
        reason: &str,
        full_patch: bool,
    ) -> Result<DriftDiffReport> {
        let installed_hash = skill::content_hash(install_path).ok();
        let (versions, dates) = owned_meta(self, &item.name, rec, installed_hash.clone())?;
        let registry = self.load_registry()?;
        let record = registry.libraries.get(&rec.library).ok_or_else(|| {
            SkillzError::Message(format!(
                "library `{}` is not registered",
                rec.library
            ))
        })?;
        let skill_rel = format!("{SKILLS_DIR}/{}", item.name);
        let mut note = owned_soft_note(&item.reason, rec, &versions);
        let mut sections = Vec::new();

        if let Some(main_rev) = versions.catalog_main_rev.clone() {
            if crate::vcs::infer_vcs(&record.path).is_some() {
                let temp = tempfile::tempdir().map_err(|e| {
                    SkillzError::Message(format!("tempdir for update preview: {e}"))
                })?;
                match vcs_ops::materialize_tree_at_rev(
                    &record.path,
                    &main_rev,
                    &skill_rel,
                    temp.path(),
                ) {
                    Ok(()) => {
                        let label = format!(
                            "installation vs Library main ({skill_rel} @ {main_rev}) — what `update` would take"
                        );
                        let (body, stat) = tree_diff::diff_skill_trees(
                            temp.path(),
                            install_path,
                            &format!("main@{main_rev}"),
                            "installation",
                            full_patch,
                        )?;
                        sections.push(DriftDiffSection {
                            label,
                            body,
                            stat: Some(stat),
                        });
                    }
                    Err(e) => {
                        vcs_ops::soft_warn(
                            format!(
                                "owned-stale-lock-materialize:{}:{}",
                                rec.library, item.name
                            ),
                            format!(
                                "could not read owned skill `{}` on library `{}` main for update preview: {e}",
                                item.name, rec.library
                            ),
                        );
                        let skip = format!(
                            "Update preview skipped: could not read owned skill on Library main ({e})."
                        );
                        match &mut note {
                            Some(n) => {
                                n.push('\n');
                                n.push_str(&skip);
                            }
                            None => note = Some(skip),
                        }
                    }
                }
            } else {
                let main_path = record.path.join(&skill_rel);
                if main_path.is_dir() {
                    let label = format!(
                        "installation vs Library checkout ({skill_rel}) — what `update` would take"
                    );
                    let (body, stat) = tree_diff::diff_skill_trees(
                        &main_path,
                        install_path,
                        "library checkout (main)",
                        "installation",
                        full_patch,
                    )?;
                    sections.push(DriftDiffSection {
                        label,
                        body,
                        stat: Some(stat),
                    });
                }
            }
        }

        Ok(DriftDiffReport {
            name: item.name.clone(),
            reason: reason.to_string(),
            entry_kind: Some("owned".into()),
            note,
            versions,
            dates,
            sections,
        })
    }

    fn examine_upstream_update_preview(
        &self,
        item: &DriftItem,
        install_path: &Path,
        rec: &InstallationLock,
        reason: &str,
        full_patch: bool,
    ) -> Result<DriftDiffReport> {
        let installed_hash = skill::content_hash(install_path).ok();
        let (versions, dates) =
            upstream_github_meta(self, &item.name, rec, installed_hash.clone())?;
        let note = upstream_soft_note(&item.reason, rec, &versions);
        let (catalog_source, catalog_parsed) =
            catalog_github_entry(self, &item.name, &rec.library)?;
        let (baseline_dir, rev_label) =
            materialize_github_pin(self.remote_refresh(), &catalog_parsed, &item.name)?;
        let label = format!(
            "installation vs Catalog pin ({catalog_source} @ {rev_label}) — what `update` would take"
        );
        let (body, stat) = tree_diff::diff_skill_trees(
            baseline_dir.path(),
            install_path,
            &format!("catalog@{rev_label}"),
            "installation",
            full_patch,
        )?;
        Ok(DriftDiffReport {
            name: item.name.clone(),
            reason: reason.to_string(),
            entry_kind: Some("upstream".into()),
            note,
            versions,
            dates,
            sections: vec![DriftDiffSection {
                label,
                body,
                stat: Some(stat),
            }],
        })
    }

    fn examine_unlocked(
        &self,
        name: &str,
        install_path: &Path,
        item: &DriftItem,
        full_patch: bool,
    ) -> Result<DriftDiffReport> {
        let installed_hash = skill::content_hash(install_path).ok();
        let touched = if install_path.is_dir() {
            skill::newest_mtime_rfc3339(install_path)
        } else {
            None
        };
        let sug = item.suggestion.as_ref();
        let mut sections = Vec::new();
        let note: Option<String>;
        let versions = DriftDiffVersions {
            lock_hash: None,
            lock_rev: None,
            installed_hash: installed_hash.clone(),
            catalog_main_rev: None,
            catalog_main_matches_lock: None,
            probed_tool_rev: None,
        };
        if let Some(CatalogSuggestion {
            library,
            kind: EntryKind::Owned,
            exact_match,
        }) = sug
        {
            let registry = self.load_registry()?;
            let record = registry.libraries.get(library).ok_or_else(|| {
                SkillzError::Message(format!("library `{library}` is not registered"))
            })?;
            let baseline = record.path.join(SKILLS_DIR).join(name);
            let label = format!("installation vs Catalog suggestion ({library}, owned)");
            let (body, stat) = tree_diff::diff_skill_trees(
                &baseline,
                install_path,
                &format!("{library}/skills/{name}"),
                "installation",
                full_patch,
            )?;
            sections.push(DriftDiffSection {
                label,
                body,
                stat: Some(stat),
            });
            note = exact_match.map(|m| {
                if m {
                    "Catalog suggestion is an exact match".into()
                } else {
                    "Catalog suggestion differs from installation".into()
                }
            });
        } else if let Some(CatalogSuggestion {
            library,
            kind: EntryKind::Upstream,
            exact_match: _,
        }) = sug
        {
            note = Some(format!(
                "unlocked upstream skill; suggested Catalog Entry is in `{library}` (hash mismatch diff needs a Lock)"
            ));
        } else if sug.is_some() {
            note = Some("unlocked skill with no diff baseline for this kind".into());
        } else {
            note = Some("no Catalog baseline for this unlocked skill".into());
        }
        Ok(DriftDiffReport {
            name: name.to_string(),
            reason: item.reason.label().to_string(),
            entry_kind: Some("unlocked".into()),
            note,
            versions,
            dates: DriftDiffDates {
                lock_rev_commit: None,
                library_main_commit: None,
                installation_last_touched: touched,
                locked_at: None,
            },
            sections,
        })
    }

    fn examine_missing_owned(
        &self,
        name: &str,
        install: Option<&InstallationLock>,
        _full_patch: bool,
    ) -> Result<DriftDiffReport> {
        let rec = install.ok_or_else(|| SkillzError::Message(format!("no Lock for `{name}`")))?;
        if rec.entry_kind != EntryKind::Owned {
            return Ok(unsupported_kind_report(
                name,
                "missing files",
                rec.entry_kind,
            ));
        }
        let (versions, dates) = owned_meta(self, name, rec, None)?;
        Ok(DriftDiffReport {
            name: name.to_string(),
            reason: "missing files".into(),
            entry_kind: Some("owned".into()),
            note: Some("installation files are missing".into()),
            versions,
            dates,
            sections: Vec::new(),
        })
    }

    fn examine_owned_hash_mismatch(
        &self,
        name: &str,
        install_path: &Path,
        rec: &InstallationLock,
        reason: &str,
        full_patch: bool,
    ) -> Result<DriftDiffReport> {
        let installed_hash = skill::content_hash(install_path).ok();
        let (versions, dates) = owned_meta(self, name, rec, installed_hash.clone())?;
        let registry = self.load_registry()?;
        let record = registry.libraries.get(&rec.library).ok_or_else(|| {
            SkillzError::Message(format!(
                "library `{}` is not registered",
                rec.library
            ))
        })?;
        let skill_rel = format!("{SKILLS_DIR}/{name}");
        let checkout = record.path.join(&skill_rel);
        let vcs = crate::vcs::infer_vcs(&record.path);
        let mut sections = Vec::new();
        let mut note = None;

        let baseline = resolve_owned_baseline(
            self.remote_refresh(),
            &record.path,
            vcs.is_some(),
            rec,
            &skill_rel,
            &checkout,
        )?;

        match baseline {
            Baseline::AtRev { dir: temp, rev } => {
                let label = format!("installation vs Lock baseline ({skill_rel} @ {rev})");
                let (body, stat) = tree_diff::diff_skill_trees(
                    temp.path(),
                    install_path,
                    &format!("lock@{rev}"),
                    "installation",
                    full_patch,
                )?;
                sections.push(DriftDiffSection {
                    label,
                    body,
                    stat: Some(stat),
                });
            }
            Baseline::Checkout { path, hash } => {
                let label =
                    format!("installation vs Lock baseline (checkout {skill_rel}, hash {hash})");
                let (body, stat) = tree_diff::diff_skill_trees(
                    &path,
                    install_path,
                    "lock baseline (checkout)",
                    "installation",
                    full_patch,
                )?;
                sections.push(DriftDiffSection {
                    label,
                    body,
                    stat: Some(stat),
                });
            }
            Baseline::NotReconstructible { checkout_hash } => {
                note = Some(
                    "The locked bytes cannot be reconstructed from Library history (no matching rev/checkout for the Lock hash)."
                        .into(),
                );
                if checkout.is_dir() {
                    let label = format!(
                        "installation vs Library checkout ({skill_rel}, checkout hash {checkout_hash})"
                    );
                    let (body, stat) = tree_diff::diff_skill_trees(
                        &checkout,
                        install_path,
                        "library checkout",
                        "installation",
                        full_patch,
                    )?;
                    sections.push(DriftDiffSection {
                        label,
                        body,
                        stat: Some(stat),
                    });
                }
            }
        }

        Ok(DriftDiffReport {
            name: name.to_string(),
            reason: reason.to_string(),
            entry_kind: Some("owned".into()),
            note,
            versions,
            dates,
            sections,
        })
    }

    fn examine_missing_upstream(
        &self,
        name: &str,
        install: Option<&InstallationLock>,
        _full_patch: bool,
    ) -> Result<DriftDiffReport> {
        let rec = install.ok_or_else(|| SkillzError::Message(format!("no Lock for `{name}`")))?;
        if rec.entry_kind != EntryKind::Upstream {
            return Ok(unsupported_kind_report(name, "missing files", rec.entry_kind));
        }
        let source = rec.source.as_deref().ok_or_else(|| {
            SkillzError::Message(format!("upstream Lock for `{name}` is missing source"))
        })?;
        if !source.starts_with("github:") {
            return Ok(unsupported_kind_report(
                name,
                "missing files",
                EntryKind::Upstream,
            ));
        }
        let (versions, dates) = upstream_github_meta(self, name, rec, None)?;
        Ok(DriftDiffReport {
            name: name.to_string(),
            reason: "missing files".into(),
            entry_kind: Some("upstream".into()),
            note: Some("installation files are missing".into()),
            versions,
            dates,
            sections: Vec::new(),
        })
    }

    fn examine_upstream_hash_mismatch(
        &self,
        name: &str,
        install_path: &Path,
        rec: &InstallationLock,
        reason: &str,
        full_patch: bool,
    ) -> Result<DriftDiffReport> {
        let source = rec.source.as_deref().ok_or_else(|| {
            SkillzError::Message(format!("upstream Lock for `{name}` is missing source"))
        })?;
        if source.starts_with("cmd:") {
            return self.examine_upstream_cmd_provided(
                name,
                install_path,
                rec,
                reason,
                full_patch,
                None,
            );
        }
        if !source.starts_with("github:") {
            return Ok(unsupported_kind_report(name, reason, EntryKind::Upstream));
        }
        let installed_hash = skill::content_hash(install_path).ok();
        let (versions, dates) = upstream_github_meta(self, name, rec, installed_hash.clone())?;
        let parsed = GithubSource::parse(source)?;
        let (baseline_dir, rev_label) = materialize_github_pin(self.remote_refresh(), &parsed, name)?;
        let lock_source = source;
        let label = format!("installation vs Lock baseline ({lock_source} @ {rev_label})");
        let (body, stat) = tree_diff::diff_skill_trees(
            baseline_dir.path(),
            install_path,
            &format!("pin@{rev_label}"),
            "installation",
            full_patch,
        )?;
        Ok(DriftDiffReport {
            name: name.to_string(),
            reason: reason.to_string(),
            entry_kind: Some("upstream".into()),
            note: None,
            versions,
            dates,
            sections: vec![DriftDiffSection {
                label,
                body,
                stat: Some(stat),
            }],
        })
    }

    fn examine_upstream_cmd_provided(
        &self,
        name: &str,
        install_path: &Path,
        rec: &InstallationLock,
        reason: &str,
        full_patch: bool,
        tool_versions: Option<(&str, Option<&str>)>,
    ) -> Result<DriftDiffReport> {
        let catalog = self.cmd_catalog_template(name, rec)?;
        let locked = match tool_versions {
            Some((l, _)) => l.to_string(),
            None => rec.rev.clone().or_else(|| {
                rec.source
                    .as_deref()
                    .and_then(|s| CmdSource::parse(s).ok())
                    .and_then(|p| p.rev)
            }).unwrap_or_default(),
        };
        let (probed, probe_note) = match tool_versions {
            Some((_, Some(p))) => (Some(p.to_string()), None),
            Some((_, None)) => (
                None,
                Some(format!(
                    "Tool version probe unavailable (Lock tool `{locked}`)."
                )),
            ),
            None => match catalog.probe_version() {
                Ok(p) => (Some(p), None),
                Err(e) => {
                    vcs_ops::soft_warn(
                        format!("tool-currency-probe:{name}"),
                        format!("could not probe tool version for skill `{name}`: {e}"),
                    );
                    (
                        None,
                        Some(format!("Tool version probe failed: {e}")),
                    )
                }
            },
        };
        let installed_hash = skill::content_hash(install_path).ok();
        let (versions, dates) =
            upstream_cmd_meta(self, name, rec, installed_hash, &locked, probed.as_deref())?;
        let baseline = materialize_cmd_catalog(&catalog, name)?;
        let path_label = probed.as_deref().unwrap_or("unavailable");
        let label = format!(
            "installation vs what the tool would write now (Lock tool `{locked}`, PATH `{path_label}`)"
        );
        let baseline_tag = probed
            .as_deref()
            .map(|p| format!("tool@{p}"))
            .unwrap_or_else(|| "tool@(probe unavailable)".to_string());
        let (body, stat) = tree_diff::diff_skill_trees(
            baseline.path(),
            install_path,
            &baseline_tag,
            "installation",
            full_patch,
        )?;
        let note = probe_note.or_else(|| {
            if reason == "tool currency" {
                probed.as_ref().map(|p| {
                    format!(
                        "Tool currency: Installation still matches the Lock; PATH tool is `{p}` (Lock observed `{locked}`)."
                    )
                })
            } else {
                None
            }
        });
        Ok(DriftDiffReport {
            name: name.to_string(),
            reason: reason.to_string(),
            entry_kind: Some("upstream".into()),
            note,
            versions,
            dates,
            sections: vec![DriftDiffSection {
                label,
                body,
                stat: Some(stat),
            }],
        })
    }
}

fn materialize_cmd_catalog(catalog: &CmdSource, name: &str) -> Result<TempDir> {
    let temp = tempfile::tempdir().map_err(|e| {
        SkillzError::Message(format!("tempdir for cmd install preview: {e}"))
    })?;
    catalog.run_install(temp.path(), name)?;
    Ok(temp)
}

fn upstream_cmd_meta(
    app: &App,
    name: &str,
    rec: &InstallationLock,
    installed_hash: Option<String>,
    locked_tool: &str,
    probed_tool: Option<&str>,
) -> Result<(DriftDiffVersions, DriftDiffDates)> {
    let config = app.load_scope_config()?;
    let install_path = skill::skill_dir(&app.scope_skills_root(&config), name);
    let touched = if install_path.is_dir() {
        skill::newest_mtime_rfc3339(&install_path)
    } else {
        None
    };
    let versions = DriftDiffVersions {
        lock_hash: Some(rec.content_hash.clone()),
        lock_rev: Some(locked_tool.to_string()),
        installed_hash,
        catalog_main_rev: None,
        catalog_main_matches_lock: None,
        probed_tool_rev: probed_tool.map(|s| s.to_string()),
    };
    let dates = DriftDiffDates {
        lock_rev_commit: None,
        library_main_commit: None,
        installation_last_touched: touched,
        locked_at: rec.locked_at.clone(),
    };
    Ok((versions, dates))
}

enum Baseline {
    AtRev {
        dir: TempDir,
        rev: String,
    },
    Checkout {
        path: PathBuf,
        hash: String,
    },
    NotReconstructible {
        checkout_hash: String,
    },
}

fn resolve_owned_baseline(
    refresh: &crate::remote_refresh::RemoteRefresh,
    lib_path: &Path,
    has_vcs: bool,
    rec: &InstallationLock,
    skill_rel: &str,
    checkout: &Path,
) -> Result<Baseline> {
    if let Some(rev) = rec.rev.as_deref() {
        if has_vcs {
            let _ = vcs_ops::ensure_rev(lib_path, rev, Some(refresh));
            let temp = tempfile::tempdir().map_err(|e| {
                SkillzError::Message(format!("tempdir for baseline: {e}"))
            })?;
            if vcs_ops::materialize_tree_at_rev(lib_path, rev, skill_rel, temp.path()).is_ok() {
                let hash = skill::content_hash(temp.path()).ok();
                if hash.as_deref() == Some(rec.content_hash.as_str()) {
                    return Ok(Baseline::AtRev {
                        dir: temp,
                        rev: rev.to_string(),
                    });
                }
            }
        }
    }
    if checkout.is_dir() {
        if let Ok(hash) = skill::content_hash(checkout) {
            if hash == rec.content_hash {
                return Ok(Baseline::Checkout { path: checkout.to_path_buf(), hash });
            }
            return Ok(Baseline::NotReconstructible {
                checkout_hash: hash,
            });
        }
    }
    Ok(Baseline::NotReconstructible {
        checkout_hash: "(missing)".into(),
    })
}

fn owned_meta(
    app: &App,
    name: &str,
    rec: &InstallationLock,
    installed_hash: Option<String>,
) -> Result<(DriftDiffVersions, DriftDiffDates)> {
    let registry = app.load_registry()?;
    let record = registry.libraries.get(&rec.library).ok_or_else(|| {
        SkillzError::Message(format!("library `{}` is not registered", rec.library))
    })?;
    let checkout_skill = record.path.join(SKILLS_DIR).join(name);
    let catalog_main_rev = if crate::vcs::infer_vcs(&record.path).is_some() {
        vcs_ops::main_rev(&record.path).ok()
    } else {
        None
    };
    let catalog_hash = skill::content_hash(&checkout_skill).ok();
    let catalog_main_matches_lock =
        catalog_hash.as_ref().map(|h| h == &rec.content_hash);
    let main_moved = catalog_main_rev.as_deref().zip(rec.rev.as_deref()).map_or(
        catalog_main_matches_lock == Some(false),
        |(main, lock)| main != lock,
    );
    let lock_rev_commit = rec
        .rev
        .as_deref()
        .and_then(|r| vcs_ops::commit_date_rfc3339(&record.path, r).ok())
        .flatten();
    let library_main_commit = if main_moved {
        catalog_main_rev
            .as_deref()
            .and_then(|r| vcs_ops::commit_date_rfc3339(&record.path, r).ok())
            .flatten()
    } else {
        None
    };
    let config = app.load_scope_config()?;
    let install_path = skill::skill_dir(&app.scope_skills_root(&config), name);
    let touched = if install_path.is_dir() {
        skill::newest_mtime_rfc3339(&install_path)
    } else {
        None
    };
    let versions = DriftDiffVersions {
        lock_hash: Some(rec.content_hash.clone()),
        lock_rev: rec.rev.clone(),
        installed_hash,
        catalog_main_rev,
        catalog_main_matches_lock,
        probed_tool_rev: None,
    };
    let dates = DriftDiffDates {
        lock_rev_commit,
        library_main_commit,
        installation_last_touched: touched,
        locked_at: rec.locked_at.clone(),
    };
    Ok((versions, dates))
}

fn materialize_github_pin(
    refresh: &crate::remote_refresh::RemoteRefresh,
    parsed: &GithubSource,
    skill_name: &str,
) -> Result<(TempDir, String)> {
    let _repo = fetch::ensure_github_checkout(refresh, parsed)?;
    let (skill_path, pinned) = fetch::resolve_github_skill(refresh, parsed, Some(skill_name))?;
    let rev_label = pinned
        .rev
        .clone()
        .or_else(|| parsed.rev.clone())
        .unwrap_or_else(|| "HEAD".into());
    let temp = tempfile::tempdir().map_err(|e| {
        SkillzError::Message(format!("tempdir for github pin baseline: {e}"))
    })?;
    skill::copy_skill_tree(&skill_path, temp.path())?;
    Ok((temp, rev_label))
}

fn upstream_github_meta(
    app: &App,
    name: &str,
    rec: &InstallationLock,
    installed_hash: Option<String>,
) -> Result<(DriftDiffVersions, DriftDiffDates)> {
    let lock_source = rec
        .source
        .as_deref()
        .ok_or_else(|| SkillzError::Message(format!("upstream Lock for `{name}` is missing source")))?;
    let lock_parsed = GithubSource::parse(lock_source)?;
    let lock_rev = rec.rev.clone().or_else(|| lock_parsed.rev.clone());

    let registry = app.load_registry()?;
    let record = registry.libraries.get(&rec.library).ok_or_else(|| {
        SkillzError::Message(format!("library `{}` is not registered", rec.library))
    })?;
    let meta = LibraryMeta::load(&record.path)?;
    let catalog_rev = meta
        .upstream
        .iter()
        .find(|e| e.name == name)
        .and_then(|e| GithubSource::parse(&e.source).ok())
        .and_then(|p| p.rev.clone());

    let repo = fetch::ensure_github_checkout(app.remote_refresh(), &lock_parsed)?;
    let rev_for_date = lock_rev.as_deref().unwrap_or("HEAD");
    let lock_rev_commit =
        vcs_ops::commit_date_rfc3339(&repo, rev_for_date).ok().flatten();

    let pins_match = match (catalog_rev.as_deref(), lock_rev.as_deref()) {
        (Some(c), Some(l)) => normalize_rev(&repo, c)? == normalize_rev(&repo, l)?,
        (None, None) => true,
        _ => false,
    };
    let catalog_moved = !pins_match;
    let library_main_commit = if catalog_moved {
        catalog_rev
            .as_deref()
            .and_then(|r| vcs_ops::commit_date_rfc3339(&repo, r).ok())
            .flatten()
    } else {
        None
    };

    let config = app.load_scope_config()?;
    let install_path = skill::skill_dir(&app.scope_skills_root(&config), name);
    let touched = if install_path.is_dir() {
        skill::newest_mtime_rfc3339(&install_path)
    } else {
        None
    };

    let versions = DriftDiffVersions {
        lock_hash: Some(rec.content_hash.clone()),
        lock_rev: lock_rev.clone(),
        installed_hash,
        catalog_main_rev: catalog_rev,
        catalog_main_matches_lock: Some(pins_match),
        probed_tool_rev: None,
    };
    let dates = DriftDiffDates {
        lock_rev_commit,
        library_main_commit,
        installation_last_touched: touched,
        locked_at: rec.locked_at.clone(),
    };
    Ok((versions, dates))
}

fn normalize_rev(repo: &Path, rev: &str) -> Result<String> {
    Ok(fetch::git_rev_parse_commit(repo, rev)?
        .unwrap_or_else(|| rev.to_string()))
}

fn catalog_github_entry(
    app: &App,
    name: &str,
    library: &str,
) -> Result<(String, GithubSource)> {
    let registry = app.load_registry()?;
    let record = registry.libraries.get(library).ok_or_else(|| {
        SkillzError::Message(format!("library `{library}` is not registered"))
    })?;
    let meta = LibraryMeta::load(&record.path)?;
    let entry = meta
        .upstream
        .iter()
        .find(|e| e.name == name)
        .ok_or_else(|| {
            SkillzError::Message(format!(
                "upstream Catalog Entry `{name}` missing from library `{library}`"
            ))
        })?;
    if !entry.source.starts_with("github:") {
        return Err(SkillzError::Message(format!(
            "Catalog Entry `{name}` is not a GitHub upstream source"
        )));
    }
    let parsed = GithubSource::parse(&entry.source)?;
    Ok((entry.source.clone(), parsed))
}

fn unsupported_kind_report(name: &str, reason: &str, kind: EntryKind) -> DriftDiffReport {
    let kind_s = match kind {
        EntryKind::Owned => "owned",
        EntryKind::Upstream => "upstream",
        EntryKind::Local => "local",
    };
    DriftDiffReport {
        name: name.to_string(),
        reason: reason.to_string(),
        entry_kind: Some(kind_s.into()),
        note: Some(match kind {
            EntryKind::Upstream => {
                "upstream drift diff is not available for this Lock source shape".into()
            }
            EntryKind::Local => "Local membership has no content-hash baseline".into(),
            EntryKind::Owned => unreachable!(),
        }),
        versions: DriftDiffVersions {
            lock_hash: None,
            lock_rev: None,
            installed_hash: None,
            catalog_main_rev: None,
            catalog_main_matches_lock: None,
            probed_tool_rev: None,
        },
        dates: DriftDiffDates {
            lock_rev_commit: None,
            library_main_commit: None,
            installation_last_touched: None,
            locked_at: None,
        },
        sections: Vec::new(),
    }
}

fn owned_soft_note(
    reason: &DriftReason,
    rec: &InstallationLock,
    versions: &DriftDiffVersions,
) -> Option<String> {
    match reason {
        DriftReason::StaleLock { library } => Some(format!(
            "Stale Lock: Installation matches Lock; Library `{library}` main has a newer revision — run `skillz update` to refresh."
        )),
        DriftReason::PendingReview {
            library,
            branch,
            rev,
        } => {
            let on_main = versions
                .catalog_main_rev
                .as_deref()
                .zip(rec.rev.as_deref())
                .map(|(main, lock)| main == lock)
                .unwrap_or(false);
            let main_line = if on_main {
                "Lock rev is main tip"
            } else {
                "Lock rev is not on main"
            };
            Some(format!(
                "Pending review: Library `{library}`, branch `{branch}`, Lock rev `{rev}` ({main_line})"
            ))
        }
        DriftReason::SquashFallout { recovery, .. } => Some(recovery.clone()),
        _ => None,
    }
}

fn upstream_soft_note(
    reason: &DriftReason,
    _rec: &InstallationLock,
    versions: &DriftDiffVersions,
) -> Option<String> {
    match reason {
        DriftReason::StaleLock { library } => Some(format!(
            "Stale Lock: Installation matches Lock; Catalog pin on Library `{library}` has a newer revision — run `skillz update` to refresh."
        )),
        DriftReason::PendingReview {
            library,
            branch,
            rev,
        } => {
            let on_main = versions.catalog_main_matches_lock == Some(true);
            let main_line = if on_main {
                "Lock pin matches Catalog main"
            } else {
                "Lock pin differs from Catalog main"
            };
            Some(format!(
                "Pending review: Library `{library}`, branch `{branch}`, Lock rev `{rev}` ({main_line})"
            ))
        }
        DriftReason::SquashFallout { recovery, .. } => Some(recovery.clone()),
        _ => None,
    }
}

fn stub_soft_report(
    name: &str,
    reason: &str,
    install: Option<&InstallationLock>,
) -> DriftDiffReport {
    DriftDiffReport {
        name: name.to_string(),
        reason: reason.to_string(),
        entry_kind: install.map(|i| match i.entry_kind {
            EntryKind::Owned => "owned".into(),
            EntryKind::Upstream => "upstream".into(),
            EntryKind::Local => "local".into(),
        }),
        note: Some(
            "Pending review / squash fallout content diff is planned in a follow-up bead".into(),
        ),
        versions: DriftDiffVersions {
            lock_hash: install.map(|i| i.content_hash.clone()),
            lock_rev: install.and_then(|i| i.rev.clone()),
            installed_hash: None,
            catalog_main_rev: None,
            catalog_main_matches_lock: None,
            probed_tool_rev: None,
        },
        dates: DriftDiffDates {
            lock_rev_commit: None,
            library_main_commit: None,
            installation_last_touched: None,
            locked_at: install.and_then(|i| i.locked_at.clone()),
        },
        sections: Vec::new(),
    }
}