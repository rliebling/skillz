//! Read-only Catalog currency: GitHub Upstream pins vs forge tip.

use std::path::Path;

use crate::fetch::{self, ensure_github_checkout};
use crate::library::UpstreamEntry;
use crate::remote_refresh::RemoteRefresh;
use crate::source::GithubSource;
use crate::vcs_ops;
use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogCurrencyRow {
    pub name: String,
    pub pinned_rev: String,
    pub tip_rev: String,
    pub tip_commit_date: Option<String>,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryCatalogStatusReport {
    pub library_name: String,
    pub rows: Vec<CatalogCurrencyRow>,
}

impl LibraryCatalogStatusReport {
    pub fn render_text(&self) -> String {
        let mut out = format!("library: {}\n", self.library_name);
        if self.rows.is_empty() {
            out.push_str("(no GitHub Upstream entries)\n");
            return out;
        }
        let mut name_w = "NAME".len();
        let mut pin_w = "PINNED".len();
        let mut tip_w = "TIP".len();
        let mut date_w = "TIP-DATE".len();
        let mut stat_w = "STATUS".len();
        let rendered: Vec<(String, String, String, String, String)> = self
            .rows
            .iter()
            .map(|r| {
                let date = r.tip_commit_date.as_deref().unwrap_or("—");
                let status = if r.current { "current" } else { "behind" };
                name_w = name_w.max(r.name.len());
                pin_w = pin_w.max(r.pinned_rev.len());
                tip_w = tip_w.max(r.tip_rev.len());
                date_w = date_w.max(date.len());
                stat_w = stat_w.max(status.len());
                (
                    r.name.clone(),
                    r.pinned_rev.clone(),
                    r.tip_rev.clone(),
                    date.to_string(),
                    status.to_string(),
                )
            })
            .collect();
        out.push_str(&format!(
            "{:<name_w$}  {:<pin_w$}  {:<tip_w$}  {:<date_w$}  {:<stat_w$}\n",
            "NAME", "PINNED", "TIP", "TIP-DATE", "STATUS"
        ));
        for (name, pin, tip, date, status) in rendered {
            out.push_str(&format!(
                "{name:<name_w$}  {pin:<pin_w$}  {tip:<tip_w$}  {date:<date_w$}  {status:<stat_w$}\n"
            ));
        }
        out
    }
}

/// Build Catalog currency rows for GitHub Upstream entries in `library.toml` (Tool-Provided omitted).
pub fn catalog_currency_rows(
    refresh: &RemoteRefresh,
    upstream: &[UpstreamEntry],
) -> Result<Vec<CatalogCurrencyRow>> {
    let mut rows = Vec::new();
    for entry in upstream {
        if !entry.source.starts_with("github:") {
            continue;
        }
        rows.push(upstream_currency_row(refresh, entry)?);
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rows)
}

fn upstream_currency_row(refresh: &RemoteRefresh, entry: &UpstreamEntry) -> Result<CatalogCurrencyRow> {
    let parsed = GithubSource::parse(&entry.source)?;
    let pinned_label = parsed.rev.clone().unwrap_or_else(|| "—".into());
    let repo_path = refresh.forge_repo_dir(&parsed);
    ensure_github_checkout(refresh, &parsed)?;
    let (tip_rev, tip_date) = github_forge_tip(refresh, &parsed, &entry.name)?;
    let pinned_norm = normalize_rev(&repo_path, &pinned_label)?;
    let tip_norm = normalize_rev(&repo_path, &tip_rev)?;
    Ok(CatalogCurrencyRow {
        name: entry.name.clone(),
        pinned_rev: pinned_label,
        tip_rev,
        tip_commit_date: tip_date,
        current: pinned_norm == tip_norm,
    })
}

fn normalize_rev(repo: &Path, rev: &str) -> Result<String> {
    if rev == "—" {
        return Ok(rev.to_string());
    }
    Ok(fetch::git_rev_parse_commit(repo, rev)?
        .unwrap_or_else(|| rev.to_string()))
}

/// Newest revision of the skill on the forge default branch.
fn github_forge_tip(
    refresh: &RemoteRefresh,
    source: &GithubSource,
    skill_name: &str,
) -> Result<(String, Option<String>)> {
    let mut no_rev = source.clone();
    no_rev.rev = None;
    let repo = ensure_github_checkout(refresh, &no_rev)?;
    let tip_rev = fetch::origin_default_commit(&repo)?;
    let mut at_tip = source.clone();
    at_tip.rev = Some(tip_rev.clone());
    let (_, pinned) = fetch::resolve_github_skill(refresh, &at_tip, Some(skill_name))?;
    let commit = pinned.rev.unwrap_or(tip_rev);
    let date = vcs_ops::commit_date_rfc3339(&repo, &commit)?;
    Ok((commit, date))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn git(repo: &std::path::Path, args: &[&str]) {
        let status = Command::new("git").args(["-C"]).arg(repo).args(args).status().unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn seed_repo(config: &Path, owner: &str, repo: &str) -> (String, String) {
        let dest = config.join("cache/github").join(owner).join(repo);
        fs::create_dir_all(dest.join("skills/demo")).unwrap();
        fs::write(dest.join("skills/demo/SKILL.md"), "# v1\n").unwrap();
        git(&dest, &["init"]);
        git(&dest, &["config", "user.email", "t@example.com"]);
        git(&dest, &["config", "user.name", "t"]);
        git(&dest, &["add", "."]);
        git(&dest, &["commit", "-m", "v1"]);
        let rev1 = fetch::git_head_rev(&dest).unwrap().unwrap();
        fs::write(dest.join("skills/demo/SKILL.md"), "# v2\n").unwrap();
        git(&dest, &["add", "."]);
        git(&dest, &["commit", "-m", "v2"]);
        let rev2 = fetch::git_head_rev(&dest).unwrap().unwrap();
        (rev1, rev2)
    }

    #[test]
    fn catalog_currency_current_and_behind() {
        let config = tempfile::tempdir().unwrap();
        let (rev1, rev2) = seed_repo(config.path(), "owner", "repo");
        assert_ne!(rev1, rev2);
        let refresh = RemoteRefresh::new(config.path());

        let behind = catalog_currency_rows(
            &refresh,
            &[UpstreamEntry {
                name: "demo".into(),
                source: format!("github:owner/repo/skills/demo@{rev1}"),
                tags: vec![],
            }],
        )
        .unwrap();
        assert_eq!(behind.len(), 1);
        assert!(!behind[0].current);
        assert_eq!(behind[0].pinned_rev, rev1);
        assert_eq!(behind[0].tip_rev, rev2);
        assert!(behind[0].tip_commit_date.is_some());

        let current = catalog_currency_rows(
            &refresh,
            &[UpstreamEntry {
                name: "demo".into(),
                source: format!("github:owner/repo/skills/demo@{rev2}"),
                tags: vec![],
            }],
        )
        .unwrap();
        assert!(current[0].current);
    }

    #[test]
    fn catalog_currency_skips_cmd_sources() {
        let config = tempfile::tempdir().unwrap();
        let refresh = RemoteRefresh::new(config.path());
        let rows = catalog_currency_rows(
            &refresh,
            &[UpstreamEntry {
                name: "tool".into(),
                source: "cmd:rexpad skill install --dir {dir}".into(),
                tags: vec![],
            }],
        )
        .unwrap();
        assert!(rows.is_empty());
    }

    #[test]
    fn catalog_currency_dedupes_forge_refresh_for_one_repo() {
        let config = tempfile::tempdir().unwrap();
        let (rev1, rev2) = seed_repo(config.path(), "owner", "repo");
        let forge_net = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let refresh = RemoteRefresh::with_options(
            config.path(),
            crate::remote_refresh::RemoteRefreshOptions {
                forge_network: Some(forge_net.clone()),
                skip_forge_network: true,
                force: Some(true),
                ..Default::default()
            },
        );
        let rows = catalog_currency_rows(
            &refresh,
            &[
                UpstreamEntry {
                    name: "a".into(),
                    source: format!("github:owner/repo/skills/demo@{rev1}"),
                    tags: vec![],
                },
                UpstreamEntry {
                    name: "b".into(),
                    source: format!("github:owner/repo/skills/demo@{rev2}"),
                    tags: vec![],
                },
            ],
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(forge_net.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn render_text_names_library() {
        let report = LibraryCatalogStatusReport {
            library_name: "personal".into(),
            rows: vec![CatalogCurrencyRow {
                name: "demo".into(),
                pinned_rev: "abc".into(),
                tip_rev: "def".into(),
                tip_commit_date: None,
                current: false,
            }],
        };
        let text = report.render_text();
        assert!(text.starts_with("library: personal\n"));
        assert!(text.contains("behind"));
    }
}