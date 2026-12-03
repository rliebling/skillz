//! Deduped remote refresh for registered Library checkouts and forge cache repos.
//!
//! Two cache keys (both under [`default_config_dir`](crate::default_config_dir)):
//! - **Library** — canonical filesystem path of a registered Library checkout (fetch only;
//!   never re-clone).
//! - **Forge** — `owner/repo` under `config_dir/cache/github/` (shallow clone once, then fetch).
//!
//! Within one `skillz` invocation, each key is refreshed from the network at most once
//! (in-process dedupe). Across invocations, persisted metadata under
//! `config_dir/remote-refresh.toml` records last successful refresh times; entries younger than
//! the TTL skip network work unless forced.
//!
//! Environment:
//! - `SKILLZ_FETCH_FRESH=1` or `true` — bypass TTL and in-process “already fresh” skips for
//!   network refresh (still dedupes multiple calls for the same key in one process).
//! - `SKILLZ_FETCH_TTL_SECS` — TTL in seconds (default **300**).
//! - `SKILLZ_FORGE_CACHE_MAX_BYTES` — max total bytes under `cache/github` before LRU eviction
//!   (default **1 GiB**).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::fetch;
use crate::source::GithubSource;
use crate::vcs_ops;
use crate::{Result, SkillzError};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RefreshKey {
    Library(String),
    Forge(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedMeta {
    #[serde(default)]
    libraries: HashMap<String, RefreshRecord>,
    #[serde(default)]
    forge: HashMap<String, ForgeRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RefreshRecord {
    refreshed_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ForgeRecord {
    refreshed_at_unix: u64,
    last_used_at_unix: u64,
    size_bytes: u64,
}

/// In-process dedupe + persisted TTL for Library and forge network refresh.
#[derive(Clone)]
pub struct RemoteRefresh {
    config_dir: PathBuf,
    ttl: Duration,
    force: bool,
    in_process: Arc<RefCell<HashSet<RefreshKey>>>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
    library_network: Arc<AtomicUsize>,
    forge_network: Arc<AtomicUsize>,
    skip_library_network: bool,
    skip_forge_network: bool,
    forge_max_bytes: u64,
}

impl std::fmt::Debug for RemoteRefresh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteRefresh")
            .field("config_dir", &self.config_dir)
            .field("ttl_secs", &self.ttl.as_secs())
            .field("force", &self.force)
            .finish()
    }
}

impl RemoteRefresh {
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self::with_options(config_dir, RemoteRefreshOptions::default())
    }

    pub fn with_options(config_dir: impl Into<PathBuf>, options: RemoteRefreshOptions) -> Self {
        let config_dir = config_dir.into();
        let ttl_secs = options
            .ttl_secs
            .or_else(|| env_u64("SKILLZ_FETCH_TTL_SECS"))
            .unwrap_or(300);
        let force = options.force.unwrap_or_else(force_from_env);
        let forge_max_bytes = options
            .forge_max_bytes
            .or_else(|| env_u64("SKILLZ_FORGE_CACHE_MAX_BYTES"))
            .unwrap_or(1_073_741_824);
        let now = options
            .now
            .unwrap_or_else(|| Arc::new(|| unix_now(SystemTime::now())));
        Self {
            config_dir,
            ttl: Duration::from_secs(ttl_secs),
            force,
            in_process: Arc::new(RefCell::new(HashSet::new())),
            now,
            library_network: options.library_network.unwrap_or_else(|| Arc::new(AtomicUsize::new(0))),
            forge_network: options.forge_network.unwrap_or_else(|| Arc::new(AtomicUsize::new(0))),
            skip_library_network: options.skip_library_network,
            skip_forge_network: options.skip_forge_network,
            forge_max_bytes,
        }
    }

    pub fn library_network_count(&self) -> usize {
        self.library_network.load(Ordering::SeqCst)
    }

    pub fn forge_network_count(&self) -> usize {
        self.forge_network.load(Ordering::SeqCst)
    }

    pub fn cache_root(&self) -> PathBuf {
        self.config_dir.join("cache")
    }

    pub fn forge_repo_dir(&self, source: &GithubSource) -> PathBuf {
        forge_dest(&self.cache_root(), source)
    }

    /// `git fetch` / `jj git fetch` on a registered Library checkout (never clones).
    pub fn refresh_library(&self, repo: &Path) -> Result<()> {
        let key = library_key(repo)?;
        self.refresh_library_key(&key, repo)
    }

    fn refresh_library_key(&self, key: &str, repo: &Path) -> Result<()> {
        let refresh_key = RefreshKey::Library(key.to_string());
        if !self.begin_in_process(refresh_key.clone()) {
            return Ok(());
        }
        let mut meta = self.load_persisted()?;
        let needs_network = self.force || !self.library_metadata_fresh(&meta, key);
        if needs_network {
            if !self.skip_library_network {
                vcs_ops::fetch_remote(repo, "origin")?;
            }
            self.library_network.fetch_add(1, Ordering::SeqCst);
            meta.libraries.insert(
                key.to_string(),
                RefreshRecord {
                    refreshed_at_unix: (self.now)(),
                },
            );
            self.save_persisted(&meta)?;
        }
        Ok(())
    }

    /// Ensure `cache/github/owner/repo` exists and refresh forge metadata from the network.
    pub fn ensure_forge(&self, source: &GithubSource) -> Result<PathBuf> {
        let cache = self.cache_root();
        let dest = forge_dest(&cache, source);
        let forge_key = forge_key(source);
        let refresh_key = RefreshKey::Forge(forge_key.clone());
        let first_for_key = self.begin_in_process(refresh_key);

        let exists = dest.join(".git").is_dir() || dest.join(".jj").is_dir();
        if !exists {
            self.maybe_evict_forge(&forge_key)?;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    SkillzError::Message(format!(
                        "failed to create cache dir {}: {e}",
                        parent.display()
                    ))
                })?;
            }
            clone_forge_shallow(source, &dest)?;
        }

        let mut meta = self.load_persisted()?;
        let needs_network = first_for_key
            && (self.force || !self.forge_metadata_fresh(&meta, &forge_key));
        if needs_network {
            if !self.skip_forge_network {
                fetch::try_fetch_origin(&dest)?;
            }
            self.forge_network.fetch_add(1, Ordering::SeqCst);
            let size = dir_size_bytes(&dest).unwrap_or(0);
            let now = (self.now)();
            meta.forge.insert(
                forge_key.clone(),
                ForgeRecord {
                    refreshed_at_unix: now,
                    last_used_at_unix: now,
                    size_bytes: size,
                },
            );
            self.save_persisted(&meta)?;
        } else {
            self.touch_forge_used(&mut meta, &forge_key, &dest);
        }
        Ok(dest)
    }

    /// Checkout a specific rev in the shared forge clone when callers need `HEAD` there.
    pub fn checkout_forge_rev(&self, source: &GithubSource, rev: &str) -> Result<PathBuf> {
        let dest = self.ensure_forge(source)?;
        fetch::fetch_and_checkout_rev(&dest, rev)?;
        Ok(dest)
    }

    fn begin_in_process(&self, key: RefreshKey) -> bool {
        let mut set = self.in_process.borrow_mut();
        set.insert(key)
    }

    fn library_metadata_fresh(&self, meta: &PersistedMeta, key: &str) -> bool {
        meta.libraries
            .get(key)
            .map(|r| self.age_within_ttl(r.refreshed_at_unix))
            .unwrap_or(false)
    }

    fn forge_metadata_fresh(&self, meta: &PersistedMeta, key: &str) -> bool {
        meta.forge
            .get(key)
            .map(|r| self.age_within_ttl(r.refreshed_at_unix))
            .unwrap_or(false)
    }

    fn age_within_ttl(&self, refreshed_at_unix: u64) -> bool {
        let now = (self.now)();
        now.saturating_sub(refreshed_at_unix) <= self.ttl.as_secs()
    }

    fn touch_forge_used(&self, meta: &mut PersistedMeta, forge_key: &str, dest: &Path) {
        let now = (self.now)();
        let size = dir_size_bytes(dest).unwrap_or(0);
        let entry = meta
            .forge
            .entry(forge_key.to_string())
            .or_insert(ForgeRecord {
                refreshed_at_unix: 0,
                last_used_at_unix: now,
                size_bytes: size,
            });
        entry.last_used_at_unix = now;
        entry.size_bytes = size;
        let _ = self.save_persisted(meta);
    }

    fn maybe_evict_forge(&self, incoming_key: &str) -> Result<()> {
        let cache_github = self.cache_root().join("github");
        if !cache_github.is_dir() {
            return Ok(());
        }
        let mut meta = self.load_persisted()?;
        let mut total: u64 = meta.forge.values().map(|r| r.size_bytes).sum();
        if total < self.forge_max_bytes {
            return Ok(());
        }
        let mut by_lru: Vec<(String, u64)> = meta
            .forge
            .iter()
            .filter(|(k, _)| k.as_str() != incoming_key)
            .map(|(k, r)| (k.clone(), r.last_used_at_unix))
            .collect();
        by_lru.sort_by_key(|(_, used)| *used);
        for (key, _) in by_lru {
            if total < self.forge_max_bytes {
                break;
            }
            let parts: Vec<&str> = key.split('/').collect();
            if parts.len() != 2 {
                continue;
            }
            let path = cache_github.join(parts[0]).join(parts[1]);
            if path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            }
            if let Some(removed) = meta.forge.remove(&key) {
                total = total.saturating_sub(removed.size_bytes);
            }
        }
        self.save_persisted(&meta)
    }

    fn meta_path(&self) -> PathBuf {
        self.config_dir.join("remote-refresh.toml")
    }

    fn load_persisted(&self) -> Result<PersistedMeta> {
        let path = self.meta_path();
        if !path.is_file() {
            return Ok(PersistedMeta::default());
        }
        let text = fs::read_to_string(&path)
            .map_err(|e| SkillzError::Message(format!("read {}: {e}", path.display())))?;
        toml::from_str(&text).map_err(|e| {
            SkillzError::Message(format!("parse {}: {e}", path.display()))
        })
    }

    fn save_persisted(&self, meta: &PersistedMeta) -> Result<()> {
        fs::create_dir_all(&self.config_dir).map_err(|e| {
            SkillzError::Message(format!(
                "failed to create {}: {e}",
                self.config_dir.display()
            ))
        })?;
        let text = toml::to_string_pretty(meta)
            .map_err(|e| SkillzError::Message(format!("serialize refresh metadata: {e}")))?;
        fs::write(self.meta_path(), text).map_err(|e| {
            SkillzError::Message(format!("write refresh metadata: {e}"))
        })
    }
}

#[derive(Default, Clone)]
pub struct RemoteRefreshOptions {
    pub ttl_secs: Option<u64>,
    pub force: Option<bool>,
    pub now: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    pub library_network: Option<Arc<AtomicUsize>>,
    pub forge_network: Option<Arc<AtomicUsize>>,
    pub skip_library_network: bool,
    pub skip_forge_network: bool,
    pub forge_max_bytes: Option<u64>,
}

fn force_from_env() -> bool {
    matches!(
        std::env::var("SKILLZ_FETCH_FRESH").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE")
    )
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

fn unix_now(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn library_key(repo: &Path) -> Result<String> {
    let canonical = fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    Ok(canonical.to_string_lossy().into_owned())
}

fn forge_key(source: &GithubSource) -> String {
    format!("{}/{}", source.owner, source.repo)
}

fn forge_dest(cache_root: &Path, source: &GithubSource) -> PathBuf {
    cache_root
        .join("github")
        .join(&source.owner)
        .join(&source.repo)
}

fn clone_forge_shallow(source: &GithubSource, dest: &Path) -> Result<()> {
    let url = source.clone_url();
    let dest_s = dest.to_string_lossy();
    let mut args: Vec<&str> = vec!["clone", "--depth", "1", "--quiet"];
    if let Some(rev) = &source.rev {
        args.push("--branch");
        args.push(rev.as_str());
    }
    args.push(&url);
    args.push(&dest_s);
    let output = vcs_ops::git_output(&args)?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(SkillzError::Message(format!(
            "git clone failed for {url}: {}",
            detail.trim()
        )));
    }
    Ok(())
}

fn dir_size_bytes(path: &Path) -> Result<u64> {
    let mut total = 0u64;
    fn walk(path: &Path, total: &mut u64) -> Result<()> {
        for entry in fs::read_dir(path).map_err(|e| {
            SkillzError::Message(format!("read_dir {}: {e}", path.display()))
        })? {
            let entry = entry.map_err(|e| {
                SkillzError::Message(format!("read_dir entry {}: {e}", path.display()))
            })?;
            let meta = entry.metadata().map_err(|e| {
                SkillzError::Message(format!("metadata {}: {e}", entry.path().display()))
            })?;
            if meta.is_dir() {
                walk(&entry.path(), total)?;
            } else {
                *total = total.saturating_add(meta.len());
            }
        }
        Ok(())
    }
    if path.is_dir() {
        walk(path, &mut total)?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::AtomicUsize;

    fn git(repo: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-C"])
            .arg(repo)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn seed_git_library(path: &Path) -> String {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("SKILL.md"), "# lib\n").unwrap();
        git(path, &["init"]);
        git(path, &["config", "user.email", "t@example.com"]);
        git(path, &["config", "user.name", "t"]);
        git(path, &["add", "."]);
        git(path, &["commit", "-m", "init"]);
        fetch::git_head_rev(path).unwrap().unwrap()
    }

    #[test]
    fn library_refresh_dedupes_in_process() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("lib");
        seed_git_library(&lib);
        let cfg = tmp.path().join("config");
        fs::create_dir_all(&cfg).unwrap();
        let lib_net = Arc::new(AtomicUsize::new(0));
        let refresh = RemoteRefresh::with_options(
            &cfg,
            RemoteRefreshOptions {
                library_network: Some(lib_net.clone()),
                skip_library_network: true,
                force: Some(true),
                ..Default::default()
            },
        );
        refresh.refresh_library(&lib).unwrap();
        refresh.refresh_library(&lib).unwrap();
        refresh.refresh_library(&lib).unwrap();
        assert_eq!(lib_net.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn ttl_skips_second_invocation() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("lib");
        seed_git_library(&lib);
        let cfg = tmp.path().join("config");
        fs::create_dir_all(&cfg).unwrap();
        let t0 = Arc::new(std::sync::atomic::AtomicU64::new(1_000_000));
        let now = Arc::new({
            let t = t0.clone();
            move || t.load(Ordering::SeqCst)
        });
        let lib_net = Arc::new(AtomicUsize::new(0));
        let opts = RemoteRefreshOptions {
            ttl_secs: Some(3600),
            now: Some(now.clone()),
            library_network: Some(lib_net.clone()),
            skip_library_network: true,
            force: Some(true),
            ..Default::default()
        };
        let r1 = RemoteRefresh::with_options(&cfg, opts.clone());
        r1.refresh_library(&lib).unwrap();
        assert_eq!(lib_net.load(Ordering::SeqCst), 1);
        let r2 = RemoteRefresh::with_options(&cfg, RemoteRefreshOptions {
            force: Some(false),
            ..opts
        });
        r2.refresh_library(&lib).unwrap();
        assert_eq!(lib_net.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn force_refresh_bypasses_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("lib");
        seed_git_library(&lib);
        let cfg = tmp.path().join("config");
        fs::create_dir_all(&cfg).unwrap();
        let t0 = 1_000_000u64;
        let now = Arc::new(move || t0);
        let lib_net = Arc::new(AtomicUsize::new(0));
        let opts = RemoteRefreshOptions {
            ttl_secs: Some(3600),
            now: Some(now),
            library_network: Some(lib_net.clone()),
            skip_library_network: true,
            force: Some(true),
            ..Default::default()
        };
        let r1 = RemoteRefresh::with_options(&cfg, opts.clone());
        r1.refresh_library(&lib).unwrap();
        let r2 = RemoteRefresh::with_options(
            &cfg,
            RemoteRefreshOptions {
                force: Some(true),
                ..opts
            },
        );
        r2.refresh_library(&lib).unwrap();
        assert_eq!(lib_net.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn forge_dedupes_in_process() {
        let tmp = tempfile::tempdir().unwrap();
        let upstream = tmp.path().join("upstream");
        fs::create_dir_all(&upstream).unwrap();
        fs::write(upstream.join("SKILL.md"), "# u\n").unwrap();
        git(&upstream, &["init"]);
        git(&upstream, &["config", "user.email", "t@example.com"]);
        git(&upstream, &["config", "user.name", "t"]);
        git(&upstream, &["add", "."]);
        git(&upstream, &["commit", "-m", "init"]);

        let cfg = tmp.path().join("config");
        fs::create_dir_all(&cfg).unwrap();
        let cache = cfg.join("cache");
        let dest = cache.join("github/acme/pkg");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let status = Command::new("git")
            .args([
                "clone",
                upstream.to_str().unwrap(),
                dest.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success());

        let forge_net = Arc::new(AtomicUsize::new(0));
        let refresh = RemoteRefresh::with_options(
            &cfg,
            RemoteRefreshOptions {
                forge_network: Some(forge_net.clone()),
                skip_forge_network: true,
                force: Some(true),
                ..Default::default()
            },
        );
        let source = GithubSource {
            owner: "acme".into(),
            repo: "pkg".into(),
            path: None,
            rev: None,
        };
        refresh.ensure_forge(&source).unwrap();
        refresh.ensure_forge(&source).unwrap();
        assert_eq!(forge_net.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn shared_forge_path_across_callers() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_a = tmp.path().join("config");
        let cfg_b = tmp.path().join("config");
        fs::create_dir_all(&cfg_a).unwrap();
        let r_a = RemoteRefresh::new(&cfg_a);
        let r_b = RemoteRefresh::new(&cfg_b);
        let source = GithubSource {
            owner: "shared".into(),
            repo: "repo".into(),
            path: None,
            rev: None,
        };
        // Local fixture: pre-create clone so no network.
        let dest = r_a.forge_repo_dir(&source);
        fs::create_dir_all(&dest).unwrap();
        git(&dest, &["init"]);
        git(&dest, &["config", "user.email", "t@example.com"]);
        git(&dest, &["config", "user.name", "t"]);
        fs::write(dest.join("SKILL.md"), "# x\n").unwrap();
        git(&dest, &["add", "."]);
        git(&dest, &["commit", "-m", "x"]);
        r_a.ensure_forge(&source).unwrap();
        r_b.ensure_forge(&source).unwrap();
        assert!(r_a.forge_repo_dir(&source).is_dir());
        assert_eq!(r_a.forge_repo_dir(&source), r_b.forge_repo_dir(&source));
        let meta_path = cfg_a.join("remote-refresh.toml");
        assert!(meta_path.is_file());
    }
}