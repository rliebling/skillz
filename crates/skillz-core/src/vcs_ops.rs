//! Shell-out helpers for committing Library Branch Locks (git / jj).

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use crate::vcs::{infer_vcs, Vcs};
use crate::{Result, SkillzError};

/// Soft advisories printed at most once per process key (e.g. per library path).
static SOFT_WARNS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

pub(crate) fn soft_warn(key: String, message: String) {
    let mut map = match SOFT_WARNS.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    if map.insert(key, message.clone()).is_none() {
        eprintln!("warning: {message}");
    }
}

#[cfg(test)]
pub(crate) fn clear_soft_warns_for_test() {
    match SOFT_WARNS.lock() {
        Ok(mut g) => g.clear(),
        Err(e) => e.into_inner().clear(),
    }
}

#[cfg(test)]
pub(crate) fn soft_warn_messages_for_test() -> Vec<String> {
    match SOFT_WARNS.lock() {
        Ok(g) => g.values().cloned().collect(),
        Err(e) => e.into_inner().values().cloned().collect(),
    }
}

#[cfg(test)]
mod materialize_test_hooks {
    use std::sync::Mutex;

    use crate::SkillzError;

    static HOOK: Mutex<Option<Hook>> = Mutex::new(None);

    struct Hook {
        skill_rel: String,
        fail_on_call: usize,
        call_count: usize,
    }

    pub fn reset() {
        match HOOK.lock() {
            Ok(mut g) => *g = None,
            Err(e) => *e.into_inner() = None,
        }
    }

    /// Fail materialize for `skill_rel` on the Nth matching call (1-based).
    pub fn fail_on_call_for_skill(skill_rel: &str, n: usize) {
        let hook = Hook {
            skill_rel: skill_rel.to_string(),
            fail_on_call: n,
            call_count: 0,
        };
        match HOOK.lock() {
            Ok(mut g) => *g = Some(hook),
            Err(e) => *e.into_inner() = Some(hook),
        }
    }

    pub fn maybe_inject_fail(skill_rel: &str) -> Option<SkillzError> {
        let mut guard = match HOOK.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let hook = guard.as_mut()?;
        if hook.skill_rel != skill_rel {
            return None;
        }
        hook.call_count += 1;
        if hook.call_count == hook.fail_on_call {
            Some(SkillzError::Message(
                "injected materialize failure for test".into(),
            ))
        } else {
            None
        }
    }
}

#[cfg(test)]
static MATERIALIZE_HOOK_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn materialize_test_hook_lock(
) -> std::sync::MutexGuard<'static, ()> {
    MATERIALIZE_HOOK_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) fn reset_materialize_test_hooks() {
    materialize_test_hooks::reset();
}

#[cfg(test)]
pub(crate) fn test_materialize_fail_on_call_for_skill(skill_rel: &str, n: usize) {
    materialize_test_hooks::fail_on_call_for_skill(skill_rel, n);
}

pub struct BranchCommit {
    pub branch: String,
    pub rev: String,
}

/// Write working tree changes on a new branch and return the commit rev.
pub fn commit_on_branch(
    repo: &Path,
    branch: &str,
    message: &str,
    paths: &[&Path],
) -> Result<BranchCommit> {
    match infer_vcs(repo) {
        Some(Vcs::Jj) => commit_jj(repo, branch, message, paths),
        Some(Vcs::Git) => commit_git(repo, branch, message, paths),
        None => Err(SkillzError::Message(format!(
            "library at {} has no git/jj metadata; init VCS before Branch Lock libcommit",
            repo.display()
        ))),
    }
}

/// Commit staged Library paths on main (direct contribution publish unit).
pub fn commit_on_main(repo: &Path, message: &str, paths: &[&Path]) -> Result<String> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            let main = git_main_branch(repo)?;
            run(repo, &["checkout", &main])?;
            for path in paths {
                let rel = path
                    .strip_prefix(repo)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .into_owned();
                run(repo, &["add", "--", &rel])?;
            }
            run(repo, &["commit", "-m", message])?;
            stdout(repo, &["rev-parse", "HEAD"])
        }
        Some(Vcs::Jj) => {
            let main = jj_main_bookmark(repo)?;
            for path in paths {
                let _ = path;
            }
            run_jj(repo, &["describe", "-m", message])?;
            run_jj(repo, &["bookmark", "set", &main, "-r", "@"])?;
            run_jj(repo, &["new"])?;
            main_rev(repo)
        }
        None => Err(SkillzError::Message(format!(
            "library at {} has no git/jj metadata; init VCS before `publish`",
            repo.display()
        ))),
    }
}

fn commit_git(repo: &Path, branch: &str, message: &str, paths: &[&Path]) -> Result<BranchCommit> {
    run(repo, &["checkout", "-B", branch])?;
    for path in paths {
        let rel = path
            .strip_prefix(repo)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned();
        run(repo, &["add", "--", &rel])?;
    }
    run(repo, &["commit", "-m", message])?;
    let rev = stdout(repo, &["rev-parse", "HEAD"])?;
    Ok(BranchCommit {
        branch: branch.to_string(),
        rev,
    })
}

fn commit_jj(repo: &Path, branch: &str, message: &str, paths: &[&Path]) -> Result<BranchCommit> {
    // Stage by describing a new change on a bookmark.
    for path in paths {
        let _ = path; // jj tracks working copy automatically
    }
    run_jj(repo, &["describe", "-m", message])?;
    run_jj(repo, &["bookmark", "set", branch, "-r", "@"])?;
    // Advance to leave the commit immutable for locking.
    run_jj(repo, &["new"])?;
    let rev = stdout_jj(repo, &["log", "-r", &format!("bookmarks({branch})"), "-T", "commit_id", "--no-graph"])?;
    let rev = rev.lines().next().unwrap_or("").trim().to_string();
    if rev.is_empty() {
        return Err(SkillzError::Message(
            "failed to resolve jj bookmark rev".into(),
        ));
    }
    Ok(BranchCommit {
        branch: branch.to_string(),
        rev,
    })
}

/// Merge a skill branch into the main line of a Library repo.
pub fn promote_branch_to_main(repo: &Path, branch: &str) -> Result<String> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            let main = git_main_branch(repo)?;
            run(repo, &["checkout", &main])?;
            run(repo, &["merge", "--no-ff", "-m", &format!("Promote {branch}"), branch])?;
            stdout(repo, &["rev-parse", "HEAD"])
        }
        Some(Vcs::Jj) => {
            let main = jj_main_bookmark(repo)?;
            run_jj(
                repo,
                &[
                    "bookmark",
                    "set",
                    &main,
                    "-r",
                    &format!("bookmarks({branch})"),
                ],
            )?;
            stdout_jj(
                repo,
                &[
                    "log",
                    "-r",
                    &format!("bookmarks({main})"),
                    "-T",
                    "commit_id",
                    "--no-graph",
                ],
            )
            .map(|s| s.lines().next().unwrap_or("").trim().to_string())
        }
        None => Err(SkillzError::Message(
            "cannot promote without git/jj".into(),
        )),
    }
}

pub fn checkout_rev(repo: &Path, rev: &str) -> Result<()> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => run(repo, &["checkout", "--detach", rev]),
        Some(Vcs::Jj) => {
            run_jj(repo, &["new", "-r", rev])?;
            Ok(())
        }
        None => Ok(()),
    }
}

/// Check out Library main tip (after fetch) so Catalog files match remote.
pub fn checkout_main(repo: &Path) -> Result<()> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            let main = git_main_branch(repo)?;
            // Prefer remote-tracking tip when present.
            let remote_main = format!("origin/{main}");
            if run(repo, &["rev-parse", "--verify", &remote_main]).is_ok() {
                run(repo, &["checkout", "-B", &main, &remote_main])?;
            } else {
                run(repo, &["checkout", &main])?;
            }
            Ok(())
        }
        Some(Vcs::Jj) => {
            let main = jj_main_bookmark(repo)?;
            run_jj(repo, &["new", "-r", &format!("bookmarks({main})")])?;
            Ok(())
        }
        None => Ok(()),
    }
}

/// Fetch from `origin` (or configured remote) so ancestry checks see remote main.
///
/// Local-only Libraries (no remotes) skip fetch. Missing remotes / missing
/// named remote emit at most one soft warning per repo per process.
pub fn fetch_remote(repo: &Path, remote: &str) -> Result<()> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            if !git_remote_exists(repo, remote) {
                warn_skip_fetch(repo, remote, git_has_any_remote(repo));
                return Ok(());
            }
            if let Err(e) = run_git_quiet(repo, &["fetch", remote, "--prune"]) {
                warn_fetch_failed(repo, remote, &e);
            }
            Ok(())
        }
        Some(Vcs::Jj) => {
            if !jj_remote_exists(repo, remote) {
                warn_skip_fetch(repo, remote, jj_has_any_remote(repo));
                return Ok(());
            }
            if let Err(e) = run_jj_quiet(repo, &["git", "fetch", "--remote", remote]) {
                warn_fetch_failed(repo, remote, &e);
            }
            Ok(())
        }
        None => Ok(()),
    }
}

fn warn_skip_fetch(repo: &Path, remote: &str, has_any: bool) {
    let path = repo.display();
    let (key, message) = if has_any {
        (
            format!("no-remote-named:{path}"),
            format!("library at {path} has no remote named `{remote}`; skipping fetch"),
        )
    } else {
        (
            format!("no-remotes:{path}"),
            format!("library at {path} has no git remotes; skipping fetch"),
        )
    };
    soft_warn(key, message);
}

fn warn_fetch_failed(repo: &Path, remote: &str, err: &SkillzError) {
    let path = repo.display();
    let detail = fetch_fail_detail(err);
    soft_warn(
        format!("fetch-failed:{path}"),
        format!("library at {path} could not fetch from `{remote}`: {detail}"),
    );
}

fn fetch_fail_detail(err: &SkillzError) -> String {
    let SkillzError::Message(m) = err;
    m.rsplit_once(": ")
        .map(|(_, d)| d.trim())
        .filter(|d| !d.is_empty())
        .unwrap_or(m.as_str())
        .to_string()
}

/// True if `rev` is an ancestor of Library main (inclusive).
pub fn is_ancestor_of_main(repo: &Path, rev: &str) -> Result<bool> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            let main = git_main_branch(repo)?;
            let status = Command::new("git")
                .args(["-C"])
                .arg(repo)
                .args(["merge-base", "--is-ancestor", rev, &main])
                .status()
                .map_err(|e| SkillzError::Message(format!("git merge-base failed: {e}")))?;
            Ok(status.success())
        }
        Some(Vcs::Jj) => {
            let main = jj_main_bookmark(repo)?;
            // `jj log -r 'rev & ::main'` non-empty ⇒ ancestor (or equal).
            let out = stdout_jj(
                repo,
                &[
                    "log",
                    "-r",
                    &format!("{rev} & ::bookmarks({main})"),
                    "-T",
                    "commit_id",
                    "--no-graph",
                ],
            )?;
            Ok(!out.trim().is_empty())
        }
        None => Err(SkillzError::Message(
            "cannot check ancestry without git/jj".into(),
        )),
    }
}

/// Ensure `rev` exists locally; try fetching it from origin when missing.
pub fn ensure_rev(
    repo: &Path,
    rev: &str,
    refresh: Option<&crate::remote_refresh::RemoteRefresh>,
) -> Result<()> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            if run_git_quiet(repo, &["cat-file", "-e", &format!("{rev}^{{commit}}")]).is_ok() {
                return Ok(());
            }
            if git_has_any_remote(repo) {
                if let Some(r) = refresh {
                    r.refresh_library(repo)?;
                } else {
                    fetch_remote(repo, "origin")?;
                }
                if run_git_quiet(repo, &["cat-file", "-e", &format!("{rev}^{{commit}}")]).is_ok()
                {
                    return Ok(());
                }
                // Last resort: fetch the SHA directly (only when origin exists).
                if git_remote_exists(repo, "origin") {
                    let _ = run_git_quiet(repo, &["fetch", "origin", rev]);
                    if run_git_quiet(repo, &["cat-file", "-e", &format!("{rev}^{{commit}}")])
                        .is_ok()
                    {
                        return Ok(());
                    }
                }
            }
            Err(SkillzError::Message(format!(
                "Lock rev `{rev}` is not present locally or on origin; fetch the Branch Lock branch or re-publish"
            )))
        }
        Some(Vcs::Jj) => {
            if jj_rev_exists(repo, rev) {
                return Ok(());
            }
            if jj_has_any_remote(repo) {
                if let Some(r) = refresh {
                    r.refresh_library(repo)?;
                } else {
                    fetch_remote(repo, "origin")?;
                }
                if jj_rev_exists(repo, rev) {
                    return Ok(());
                }
            }
            Err(SkillzError::Message(format!(
                "Lock rev `{rev}` is not present in the jj repo; fetch or re-publish"
            )))
        }
        None => Ok(()),
    }
}

fn jj_rev_exists(repo: &Path, rev: &str) -> bool {
    stdout_jj(repo, &["log", "-r", rev, "-T", "commit_id", "--no-graph"])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

/// Whether `refs/remotes/origin/<branch>` (or jj bookmark) exists.
pub fn remote_branch_exists(repo: &Path, branch: &str) -> bool {
    match infer_vcs(repo) {
        Some(Vcs::Git) => stdout(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/remotes/origin/{branch}"),
            ],
        )
        .is_ok(),
        // jj bookmarks are local until pushed; treat presence as remote-or-local.
        Some(Vcs::Jj) => jj_bookmark_exists(repo, branch),
        None => false,
    }
}

/// Whether the branch/bookmark exists locally.
pub fn local_branch_exists(repo: &Path, branch: &str) -> bool {
    match infer_vcs(repo) {
        Some(Vcs::Git) => stdout(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok(),
        Some(Vcs::Jj) => jj_bookmark_exists(repo, branch),
        None => false,
    }
}

/// Push a local branch to `remote` (best-effort; caller may soft-fail).
pub fn push_branch(repo: &Path, branch: &str, remote: &str) -> Result<()> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => run(repo, &["push", "-u", remote, branch]),
        Some(Vcs::Jj) => run_jj(
            repo,
            &["git", "push", "--remote", remote, "--bookmark", branch],
        ),
        None => Err(SkillzError::Message(format!(
            "library at {} has no git/jj metadata; cannot push",
            repo.display()
        ))),
    }
}

/// Best-effort PR/MR open via `gh` or `glab`. Returns `Ok(None)` if neither CLI exists.
pub fn try_open_merge_request(
    repo: &Path,
    branch: &str,
    title: &str,
    body: &str,
) -> std::result::Result<Option<String>, String> {
    if which_bin("gh") {
        let output = Command::new("gh")
            .args([
                "pr",
                "create",
                "--head",
                branch,
                "--title",
                title,
                "--body",
                body,
            ])
            .current_dir(repo)
            .output()
            .map_err(|e| format!("gh failed to start: {e}"))?;
        if output.status.success() {
            let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !url.is_empty() {
                return Ok(Some(url));
            }
            return Ok(Some("(gh pr create succeeded)".into()));
        }
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("gh pr create exited {}", output.status)
        } else {
            err
        });
    }
    if which_bin("glab") {
        let output = Command::new("glab")
            .args([
                "mr",
                "create",
                "--source-branch",
                branch,
                "--title",
                title,
                "--description",
                body,
                "--yes",
            ])
            .current_dir(repo)
            .output()
            .map_err(|e| format!("glab failed to start: {e}"))?;
        if output.status.success() {
            let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !url.is_empty() {
                return Ok(Some(url));
            }
            return Ok(Some("(glab mr create succeeded)".into()));
        }
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("glab mr create exited {}", output.status)
        } else {
            err
        });
    }
    Ok(None)
}

/// Copy-paste commands when forge CLI is missing or auth failed.
pub fn copy_paste_open_pr_commands(repo: &Path, branch: &str) -> Vec<String> {
    vec![
        format!(
            "gh -C {} pr create --head {branch} --fill",
            repo.display()
        ),
        format!(
            "glab -C {} mr create --source-branch {branch} --fill",
            repo.display()
        ),
        format!(
            "# or open the host compare URL for branch `{branch}` against main"
        ),
    ]
}

fn which_bin(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn main_rev(repo: &Path) -> Result<String> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            let main = git_main_branch(repo)?;
            stdout(repo, &["rev-parse", &main])
        }
        Some(Vcs::Jj) => {
            let main = jj_main_bookmark(repo)?;
            stdout_jj(
                repo,
                &[
                    "log",
                    "-r",
                    &format!("bookmarks({main})"),
                    "-T",
                    "commit_id",
                    "--no-graph",
                ],
            )
            .map(|s| s.lines().next().unwrap_or("").trim().to_string())
        }
        None => Err(SkillzError::Message("no VCS main rev".into())),
    }
}

fn git_main_branch(repo: &Path) -> Result<String> {
    for candidate in ["main", "master"] {
        if stdout(repo, &["rev-parse", "--verify", "--quiet", candidate]).is_ok() {
            return Ok(candidate.to_string());
        }
    }
    soft_warn(
        format!("no-main:{}", repo.display()),
        format!(
            "library at {} has no `main` or `master` branch; pending-review checks use local history only",
            repo.display()
        ),
    );
    Ok("main".into())
}

fn jj_main_bookmark(repo: &Path) -> Result<String> {
    for candidate in ["main", "master"] {
        if jj_bookmark_exists(repo, candidate) {
            return Ok(candidate.to_string());
        }
    }
    soft_warn(
        format!("no-main:{}", repo.display()),
        format!(
            "library at {} has no `main` or `master` bookmark; pending-review checks use local history only",
            repo.display()
        ),
    );
    Ok("main".into())
}

fn jj_bookmark_exists(repo: &Path, name: &str) -> bool {
    // `jj bookmark list NAME` exits 0 with empty stdout when missing (and may
    // warn on stderr) — capture output and require a non-empty listing.
    stdout_jj(repo, &["bookmark", "list", name])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

fn git_remote_exists(repo: &Path, remote: &str) -> bool {
    stdout(repo, &["remote", "get-url", remote]).is_ok()
}

fn git_has_any_remote(repo: &Path) -> bool {
    stdout(repo, &["remote"])
        .map(|s| s.lines().any(|l| !l.trim().is_empty()))
        .unwrap_or(false)
}

fn jj_remote_exists(repo: &Path, remote: &str) -> bool {
    match stdout_jj(repo, &["git", "remote", "list"]) {
        Ok(s) => s.lines().any(|line| {
            line.split_whitespace()
                .next()
                .is_some_and(|name| name == remote)
        }),
        Err(_) => false,
    }
}

fn jj_has_any_remote(repo: &Path) -> bool {
    stdout_jj(repo, &["git", "remote", "list"])
        .map(|s| s.lines().any(|l| !l.trim().is_empty()))
        .unwrap_or(false)
}

/// Run `git` with stdout/stderr captured (same TUI-safety rationale as [`run_jj`]).
fn run(repo: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .args(["-C"])
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| SkillzError::Message(format!("git failed: {e}")))?;
    if !output.status.success() {
        let detail = cmd_fail_detail(&output);
        return Err(SkillzError::Message(format!(
            "git {} failed in {}: {detail}",
            args.join(" "),
            repo.display()
        )));
    }
    Ok(())
}

fn run_git_quiet(repo: &Path, args: &[&str]) -> Result<()> {
    run(repo, args)
}

/// Run `git -C <repo> …` with stdout/stderr captured so clone/fetch progress does not hit the TTY.
pub(crate) fn git_in_repo_output(repo: &Path, args: &[&str]) -> Result<std::process::Output> {
    Command::new("git")
        .args(["-C"])
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| SkillzError::Message(format!("git failed: {e}")))
}

pub(crate) fn git_in_repo_ok(repo: &Path, args: &[&str]) -> bool {
    git_in_repo_output(repo, args)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Run `git …` (no `-C`) with stdout/stderr captured — e.g. `git clone`.
pub(crate) fn git_output(args: &[&str]) -> Result<std::process::Output> {
    Command::new("git")
        .args(args)
        .output()
        .map_err(|e| SkillzError::Message(format!("git failed: {e}")))
}

fn stdout(repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(["-C"])
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| SkillzError::Message(format!("git failed: {e}")))?;
    if !output.status.success() {
        return Err(SkillzError::Message(format!(
            "git {} failed in {}",
            args.join(" "),
            repo.display()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Run `jj` with stdout/stderr captured.
///
/// Never inherit the process TTY: `jj new` / `bookmark set` / `status` print
/// working-copy chatter that corrupts Ratatui boards (`drift -i`) and other
/// skillz-owned displays.
fn run_jj(repo: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("jj")
        .args(["-R"])
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| SkillzError::Message(format!("jj failed: {e}")))?;
    if !output.status.success() {
        let detail = cmd_fail_detail(&output);
        return Err(SkillzError::Message(format!(
            "jj {} failed in {}: {detail}",
            args.join(" "),
            repo.display()
        )));
    }
    Ok(())
}

/// Alias kept for call sites that historically meant "best-effort quiet".
fn run_jj_quiet(repo: &Path, args: &[&str]) -> Result<()> {
    run_jj(repo, args)
}

fn cmd_fail_detail(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = if !stderr.trim().is_empty() {
        stderr.trim()
    } else {
        stdout.trim()
    };
    if detail.is_empty() {
        output.status.to_string()
    } else {
        detail.to_string()
    }
}

fn stdout_jj(repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("jj")
        .args(["-R"])
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| SkillzError::Message(format!("jj failed: {e}")))?;
    if !output.status.success() {
        let detail = cmd_fail_detail(&output);
        return Err(SkillzError::Message(format!(
            "jj {} failed in {}: {detail}",
            args.join(" "),
            repo.display()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Snapshot the working copy when using jj (`jj status`); no-op for git/none.
pub fn snapshot_working_copy(repo: &Path) -> Result<()> {
    match infer_vcs(repo) {
        Some(Vcs::Jj) => run_jj(repo, &["status"]),
        Some(Vcs::Git) | None => Ok(()),
    }
}

/// Tracked files under `skills_rel` (repo-relative) that differ from HEAD/@-.
///
/// Untracked paths are ignored so brand-new skill trees can be migrated.
pub fn dirty_tracked_under(repo: &Path, skills_rel: &str) -> Result<Vec<String>> {
    let skills_rel = skills_rel.trim_matches('/');
    match infer_vcs(repo) {
        Some(Vcs::Git) => dirty_tracked_git(repo, skills_rel),
        Some(Vcs::Jj) => {
            snapshot_working_copy(repo)?;
            dirty_tracked_jj(repo, skills_rel)
        }
        None => Ok(Vec::new()),
    }
}

fn under_skills_prefix(path: &str, skills_rel: &str) -> bool {
    path == skills_rel || path.starts_with(&format!("{skills_rel}/"))
}

fn dirty_tracked_git(repo: &Path, skills_rel: &str) -> Result<Vec<String>> {
    // `-uno` omits untracked; still shows modified/deleted/staged tracked files.
    let output = Command::new("git")
        .args(["-C"])
        .arg(repo)
        .args(["status", "--porcelain=v1", "-uno", "--", skills_rel])
        .output()
        .map_err(|e| SkillzError::Message(format!("git status failed: {e}")))?;
    if !output.status.success() {
        return Err(SkillzError::Message(format!(
            "git status failed in {}",
            repo.display()
        )));
    }
    let mut dirty = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if line.len() < 4 {
            continue;
        }
        let path = line[3..].trim();
        // Rename lines: `R  old -> new`
        let path = path
            .rsplit_once(" -> ")
            .map(|(_, new)| new)
            .unwrap_or(path);
        if under_skills_prefix(path, skills_rel) {
            dirty.push(path.to_string());
        }
    }
    dirty.sort();
    dirty.dedup();
    Ok(dirty)
}

fn dirty_tracked_jj(repo: &Path, skills_rel: &str) -> Result<Vec<String>> {
    let parent_files = stdout_jj(repo, &["file", "list", "-r", "@-"])?;
    let tracked: std::collections::BTreeSet<&str> = parent_files.lines().collect();
    let changed = stdout_jj(repo, &["diff", "--name-only", "--from", "@-"])?;
    let mut dirty = Vec::new();
    for path in changed.lines() {
        if under_skills_prefix(path, skills_rel) && tracked.contains(path) {
            dirty.push(path.to_string());
        }
    }
    dirty.sort();
    dirty.dedup();
    Ok(dirty)
}

/// Committer timestamp for `rev`, RFC3339 when the VCS exposes it.
pub fn commit_date_rfc3339(repo: &Path, rev: &str) -> Result<Option<String>> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            let raw = stdout(repo, &["log", "-1", "--format=%cI", rev])?;
            if raw.is_empty() {
                Ok(None)
            } else {
                Ok(Some(raw))
            }
        }
        Some(Vcs::Jj) => {
            let out = stdout_jj(repo, &["log", "-r", rev, "--no-graph"])?;
            Ok(parse_jj_committer_timestamp(&out))
        }
        None => Ok(None),
    }
}

/// jj fileset spelling for a repo-relative path when using `jj -R` from another cwd.
fn jj_repo_relative_fileset(rel: &str) -> String {
    let rel = rel.trim_matches('/');
    if rel.is_empty() {
        String::new()
    } else {
        format!("root:{rel}")
    }
}

fn parse_jj_committer_timestamp(log_block: &str) -> Option<String> {
    for line in log_block.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("Committer:") else {
            continue;
        };
        // `Name <email> (2026-12-03 10:41:54)` → treat as UTC RFC3339-ish.
        let open = rest.rfind('(')?;
        let close = rest.rfind(')')?;
        if close <= open + 1 {
            return None;
        }
        let stamp = &rest[open + 1..close];
        let parts: Vec<&str> = stamp.split_whitespace().collect();
        if parts.len() >= 2 {
            return Some(format!("{}T{}:00Z", parts[0], parts[1]));
        }
    }
    None
}

/// Repo-relative paths under `prefix` (directory or file) at `rev`.
pub fn list_paths_at_rev(repo: &Path, rev: &str, prefix: &str) -> Result<Vec<String>> {
    let prefix = prefix.trim_matches('/');
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            let mut args = vec!["ls-tree", "-r", "--name-only", rev, "--"];
            if prefix.is_empty() {
                args.pop(); // drop "--"
                args.pop();
            } else {
                args.push(prefix);
            }
            let out = stdout(repo, &args)?;
            Ok(out
                .lines()
                .filter(|l| !l.is_empty())
                .map(|s| s.to_string())
                .collect())
        }
        Some(Vcs::Jj) => {
            // `-T path` concatenates multiple files with no separator; newline template keeps
            // repo-relative paths parseable (including with `jj -R` from another cwd).
            const JJ_PATH_TEMPLATE: &str = r#"path ++ "\n""#;
            let fileset = jj_repo_relative_fileset(prefix);
            let out = if fileset.is_empty() {
                stdout_jj(repo, &["file", "list", "-r", rev, "-T", JJ_PATH_TEMPLATE])?
            } else {
                stdout_jj(
                    repo,
                    &[
                        "file",
                        "list",
                        "-r",
                        rev,
                        "-T",
                        JJ_PATH_TEMPLATE,
                        &fileset,
                    ],
                )?
            };
            Ok(out
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect())
        }
        None => Ok(Vec::new()),
    }
}

/// File bytes at `rev:path` (repo-relative).
pub fn read_blob_at_rev(repo: &Path, rev: &str, rel_path: &str) -> Result<Vec<u8>> {
    match infer_vcs(repo) {
        Some(Vcs::Git) => {
            let spec = format!("{rev}:{rel_path}");
            let output = Command::new("git")
                .args(["-C"])
                .arg(repo)
                .args(["show", &spec])
                .output()
                .map_err(|e| SkillzError::Message(format!("git show failed: {e}")))?;
            if !output.status.success() {
                return Err(SkillzError::Message(format!(
                    "git show `{spec}` failed in {}",
                    repo.display()
                )));
            }
            Ok(output.stdout)
        }
        Some(Vcs::Jj) => {
            let fileset = jj_repo_relative_fileset(rel_path);
            let output = Command::new("jj")
                .args(["-R"])
                .arg(repo)
                .args([
                    "--ignore-working-copy",
                    "file",
                    "show",
                    "-r",
                    rev,
                    "--",
                    &fileset,
                ])
                .output()
                .map_err(|e| SkillzError::Message(format!("jj file show failed: {e}")))?;
            if !output.status.success() {
                return Err(SkillzError::Message(format!(
                    "jj file show `-r {rev} {rel_path}` failed in {}",
                    repo.display()
                )));
            }
            Ok(output.stdout)
        }
        None => Err(SkillzError::Message(format!(
            "no VCS at {}",
            repo.display()
        ))),
    }
}

/// Copy `skill_rel` (e.g. `skills/name`) from `rev` into `dest` without touching the checkout.
pub fn materialize_tree_at_rev(
    repo: &Path,
    rev: &str,
    skill_rel: &str,
    dest: &Path,
) -> Result<()> {
    #[cfg(test)]
    if let Some(e) = materialize_test_hooks::maybe_inject_fail(skill_rel) {
        return Err(e);
    }
    let paths: Vec<String> = list_paths_at_rev(repo, rev, skill_rel)?
        .into_iter()
        .filter(|p| p.starts_with(skill_rel))
        .collect();
    if paths.is_empty() {
        return Err(SkillzError::Message(format!(
            "no files at `{skill_rel}` in rev `{rev}`"
        )));
    }
    std::fs::create_dir_all(dest).map_err(|e| {
        SkillzError::Message(format!("failed to create {}: {e}", dest.display()))
    })?;
    for rel in paths {
        let skill_prefix = format!("{skill_rel}/");
        let within = rel
            .strip_prefix(&skill_prefix)
            .or_else(|| rel.strip_prefix(skill_rel).map(|s| s.trim_start_matches('/')))
            .unwrap_or("");
        if within.is_empty() {
            continue;
        }
        let bytes = read_blob_at_rev(repo, rev, &rel)?;
        let out = dest.join(within);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                SkillzError::Message(format!("failed to create {}: {e}", parent.display()))
            })?;
        }
        std::fs::write(&out, bytes).map_err(|e| {
            SkillzError::Message(format!("failed to write {}: {e}", out.display()))
        })?;
    }
    Ok(())
}

/// Initialize a bare-minimum git repo with an empty main commit (tests).
pub fn init_git_repo(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path).ok();
    run(path, &["init"])?;
    run(path, &["config", "user.email", "skillz@example.com"])?;
    run(path, &["config", "user.name", "skillz"])?;
    // Empty commit so main exists.
    run(path, &["commit", "--allow-empty", "-m", "init"])?;
    // Ensure branch named main.
    let _ = run(path, &["branch", "-M", "main"]);
    Ok(())
}

/// Colocated jj repo rooted at `path` (tests).
pub fn init_jj_colocate(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path).map_err(|e| {
        SkillzError::Message(format!("failed to create {}: {e}", path.display()))
    })?;
    let status = Command::new("jj")
        .args(["git", "init", "--colocate"])
        .current_dir(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| SkillzError::Message(format!("jj git init failed: {e}")))?;
    if !status.success() {
        return Err(SkillzError::Message(
            "jj git init --colocate failed".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;

    /// Soft-warn map is process-global; serialize tests that assert on it.
    static SOFT_WARN_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    fn msgs_for(repo: &Path) -> Vec<String> {
        let needle = repo.display().to_string();
        soft_warn_messages_for_test()
            .into_iter()
            .filter(|m| m.contains(&needle))
            .collect()
    }

    #[test]
    fn fetch_remote_failure_warns_once_git() {
        let _guard = SOFT_WARN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_soft_warns_for_test();
        let tmp = temp_dir();
        let repo = tmp.path().join("lib");
        init_git_repo(&repo).unwrap();
        run(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://127.0.0.1:9/skillz-fetch-remote-test-invalid",
            ],
        )
        .unwrap();

        for _ in 0..3 {
            fetch_remote(&repo, "origin").unwrap();
        }

        let msgs = msgs_for(&repo);
        assert_eq!(msgs.len(), 1, "expected one soft warn, got {msgs:?}");
        assert!(
            msgs[0].contains("could not fetch from `origin`"),
            "unexpected message: {}",
            msgs[0]
        );
    }

    #[test]
    fn fetch_remote_no_remotes_warns_once_git() {
        let _guard = SOFT_WARN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_soft_warns_for_test();
        let tmp = temp_dir();
        let repo = tmp.path().join("lib");
        init_git_repo(&repo).unwrap();
        assert!(!git_has_any_remote(&repo));

        for _ in 0..3 {
            fetch_remote(&repo, "origin").unwrap();
        }

        let msgs = msgs_for(&repo);
        assert_eq!(msgs.len(), 1, "expected one soft warn, got {msgs:?}");
        assert!(
            msgs[0].contains("no git remotes"),
            "unexpected message: {}",
            msgs[0]
        );
    }

    #[test]
    fn main_missing_warns_once_git() {
        let _guard = SOFT_WARN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_soft_warns_for_test();
        let tmp = temp_dir();
        let repo = tmp.path().join("lib");
        fs::create_dir_all(&repo).unwrap();
        run(&repo, &["init"]).unwrap();
        run(&repo, &["config", "user.email", "skillz@example.com"]).unwrap();
        run(&repo, &["config", "user.name", "skillz"]).unwrap();
        // Detached empty commit, no main/master branch name.
        run(&repo, &["commit", "--allow-empty", "-m", "init"]).unwrap();
        let head = stdout(&repo, &["rev-parse", "HEAD"]).unwrap();
        run_git_quiet(&repo, &["checkout", "--detach", &head]).unwrap();
        // Delete the default branch ref if present so neither main nor master exists.
        let _ = run_git_quiet(&repo, &["branch", "-D", "main"]);
        let _ = run_git_quiet(&repo, &["branch", "-D", "master"]);

        for _ in 0..3 {
            let _ = git_main_branch(&repo).unwrap();
        }

        let msgs = msgs_for(&repo);
        assert_eq!(msgs.len(), 1, "expected one soft warn, got {msgs:?}");
        assert!(
            msgs[0].contains("no `main` or `master` branch"),
            "unexpected message: {}",
            msgs[0]
        );
    }

    #[test]
    fn fetch_remote_failure_warns_once_jj() {
        if !which_bin("jj") {
            return;
        }
        let _guard = SOFT_WARN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_soft_warns_for_test();
        let tmp = temp_dir();
        let repo = tmp.path().join("lib");
        init_jj_colocate(&repo).unwrap();
        run_jj(
            &repo,
            &[
                "git",
                "remote",
                "add",
                "origin",
                "https://127.0.0.1:9/skillz-fetch-remote-test-invalid",
            ],
        )
        .unwrap();

        for _ in 0..3 {
            fetch_remote(&repo, "origin").unwrap();
        }

        let msgs = msgs_for(&repo);
        assert_eq!(msgs.len(), 1, "expected one soft warn, got {msgs:?}");
        assert!(
            msgs[0].contains("could not fetch from `origin`"),
            "unexpected message: {}",
            msgs[0]
        );
    }

    #[test]
    fn fetch_remote_and_main_missing_warn_once_each_jj() {
        if !which_bin("jj") {
            return;
        }
        let _guard = SOFT_WARN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_soft_warns_for_test();
        let tmp = temp_dir();
        let repo = tmp.path().join("lib");
        init_jj_colocate(&repo).unwrap();
        // Fresh jj repo: no remotes, no main bookmark.
        assert!(!jj_has_any_remote(&repo));
        assert!(!jj_bookmark_exists(&repo, "main"));

        for _ in 0..3 {
            fetch_remote(&repo, "origin").unwrap();
            let _ = jj_main_bookmark(&repo).unwrap();
            let _ = is_ancestor_of_main(&repo, "root()").unwrap();
        }

        let msgs = msgs_for(&repo);
        assert_eq!(
            msgs.len(),
            2,
            "expected one no-remotes + one no-main warn, got {msgs:?}"
        );
        assert!(
            msgs.iter().any(|m| m.contains("no git remotes")),
            "missing remotes warn: {msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("no `main` or `master` bookmark")),
            "missing main warn: {msgs:?}"
        );
    }

    #[test]
    fn jj_bookmark_exists_false_for_missing_name() {
        if !which_bin("jj") {
            return;
        }
        let tmp = temp_dir();
        let repo = tmp.path().join("lib");
        init_jj_colocate(&repo).unwrap();
        assert!(!jj_bookmark_exists(&repo, "main"));
        assert!(!jj_bookmark_exists(&repo, "does-not-exist"));
    }

    #[test]
    fn jj_list_paths_at_rev_cross_cwd_uses_root_fileset() {
        if !which_bin("jj") {
            return;
        }
        let tmp = temp_dir();
        let repo = tmp.path().join("lib");
        init_jj_colocate(&repo).unwrap();
        fs::create_dir_all(repo.join("skills/foo")).unwrap();
        fs::write(repo.join("skills/foo/SKILL.md"), "hi").unwrap();
        fs::write(repo.join("skills/foo/extra.md"), "more").unwrap();
        run_jj(&repo, &["describe", "-m", "init"]).unwrap();
        run_jj(&repo, &["bookmark", "set", "main", "-r", "@"]).unwrap();
        run_jj(&repo, &["new"]).unwrap();
        let rev = main_rev(&repo).unwrap();

        let paths = list_paths_at_rev(&repo, &rev, "skills/foo").unwrap();
        assert_eq!(
            paths,
            ["skills/foo/SKILL.md", "skills/foo/extra.md"],
            "jj file list must not concatenate paths into one line"
        );

        let bytes = read_blob_at_rev(&repo, &rev, "skills/foo/SKILL.md").unwrap();
        assert_eq!(bytes, b"hi");
    }

    #[test]
    fn jj_materialize_multi_file_skill_from_foreign_cwd() {
        if !which_bin("jj") {
            return;
        }
        let tmp = temp_dir();
        let repo = tmp.path().join("lib");
        let foreign = tmp.path().join("foreign-cwd");
        fs::create_dir_all(foreign.join("nested")).unwrap();
        init_jj_colocate(&repo).unwrap();
        fs::create_dir_all(repo.join("skills/foo/references")).unwrap();
        fs::write(repo.join("skills/foo/SKILL.md"), "skill").unwrap();
        fs::write(repo.join("skills/foo/references/doc.md"), "doc").unwrap();
        run_jj(&repo, &["describe", "-m", "init"]).unwrap();
        run_jj(&repo, &["bookmark", "set", "main", "-r", "@"]).unwrap();
        run_jj(&repo, &["new"]).unwrap();
        let rev = main_rev(&repo).unwrap();

        let dest = tempfile::tempdir().expect("tempdir");
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(&foreign).unwrap();
        let materialized =
            materialize_tree_at_rev(&repo, &rev, "skills/foo", dest.path());
        std::env::set_current_dir(prev).unwrap();
        materialized.expect("materialize from foreign cwd");

        assert!(dest.path().join("SKILL.md").is_file());
        assert!(dest.path().join("references/doc.md").is_file());
        let hash = crate::skill::content_hash(dest.path()).expect("hash");
        assert!(!hash.is_empty());
    }
}
