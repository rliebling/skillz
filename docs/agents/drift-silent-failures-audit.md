# Drift / freshness silent-failure audit

Inventory of `skillz-core` paths where a failed prerequisite can yield **no drift/freshness signal** without a warning. Completed fix: **z-coa** (jj `root:` fileset for `materialize_tree_at_rev` cross-cwd).

Legend: **Keep** = intentional filter; **Fix** = infrastructure failure should warn or surface soft signal.

## Summary table

| Site | File | Today | Verdict | Follow-up |
|------|------|-------|---------|-----------|
| Owned stale lock — materialize | `lib.rs` `classify_owned_stale_lock` | `materialize_tree_at_rev` `is_err()` → `Ok(None)` | **Fix** (residual) | **z-4ib.2** |
| Owned stale lock — hash at main | same | `content_hash(...).ok()` → `None` | **Fix** (minor) | **z-4ib.2** |
| GitHub stale lock — filters | `lib.rs` `classify_github_stale_lock` | Early `Ok(None)` on kind/branch/hash/source | **Keep** | — |
| GitHub stale lock — forge/network | same | `ensure_forge`, `git_rev_parse_commit` propagate `Err` | **Keep** | — |
| Tool currency — probe | `lib.rs` `classify_tool_currency` | `probe_version` `Err(_)` → `Ok(None)` | **Fix** | **z-4ib.1** |
| Tool currency — drift diff | `drift_diff.rs` `examine_upstream_cmd_provided` | `probe_version` err → use `locked` as probed | **Fix** | **z-4ib.1** |
| Branch / pending review | `lib.rs` `classify_branch_lock` | `branch: None` → skip; merged rev → `Ok(None)` | **Keep** | — |
| Branch / pending review — VCS | same | `ensure_rev`, registry errors propagate | **Keep** | — |
| Drift diff — owned main preview | `drift_diff.rs` `examine_owned_update_preview` | `let _ = materialize_tree_at_rev(...)` then diff | **Fix** | **z-4ib.3** |
| Drift diff — baseline | `drift_diff.rs` `resolve_owned_baseline` | `let _ = ensure_rev`; materialize only if `is_ok()` | **Keep** (fallback to checkout) | — |
| Drift diff — metadata | `drift_diff.rs` `owned_meta` | `main_rev(...).ok()` hides VCS errors | **Fix** (minor) | **z-4ib.3** |
| jj/git — list at rev | `vcs_ops.rs` `list_paths_at_rev` | `infer_vcs` `None` → empty vec | **Keep** (non-VCS libs) | — |
| jj/git — materialize | `vcs_ops.rs` `materialize_tree_at_rev` | Errors return `Err` (callers decide) | **Keep** at helper | — |
| jj/git — cross-cwd jj | `vcs_ops.rs` `jj_repo_relative_fileset` | `root:<path>` filesets | **Fixed** | **z-coa** |
| jj/git — fetch | `vcs_ops.rs` `fetch_remote` | `let _ = run_*_quiet(fetch…)` on failure | **Fix** | **z-4ib.4** |
| jj/git — no remote | same | `soft_warn` once, skip fetch | **Keep** | — |
| jj/git — missing main bookmark | `git_main_branch` / `jj_main_bookmark` | `soft_warn` once, assume `main` | **Keep** | — |
| Branch existence probe | `vcs_ops.rs` `remote_branch_exists` | `false` if rev-parse fails | **Keep** (conservative → squash fallout) | — |

Completed jj cross-cwd fix: **z-coa** (closed).

## Per-site notes

### Owned stale lock (`classify_owned_stale_lock`)

After **z-coa**, jj cross-cwd materialize works for the common case. The classifier still treats **any** materialize failure like “not stale”: no stderr, no soft row. That hides corrupt repos, missing skill on main, jj/git CLI failures, and empty file lists.

`skill::content_hash` on the materialized temp dir or checkout uses `.ok()`; I/O failure becomes `None` (same as “could not compare”).

**Recommendation:** `vcs_ops::soft_warn` (once per skill/library key) on materialize failure when install hash still matches lock; optional future `DriftReason::CheckUnavailable` soft row. Do not fail `drift --check`.

### GitHub stale lock (`classify_github_stale_lock`)

Early exits are correct: wrong `entry_kind`, branch locks, hash mismatch, non-`github:` source. Catalog pin comparison uses forge refresh; failures return `Err` to the caller rather than silent skip.

### Tool currency (`classify_tool_currency` / drift diff)

When installation matches lock hash but the catalog `cmd:` template’s `probe_version()` fails (binary missing, command error, timeout), drift **omits** the tool-currency row entirely. Drift diff substitutes the locked version as “probed”, which can show a **misleading** empty or self diff.

**Recommendation:** Soft drift row or stderr warning naming skill + probe error; drift diff should surface probe failure in versions/note instead of faking `probed == locked`.

### Branch lock (`classify_branch_lock`)

Skipping when `branch` is absent (main locks) or when `is_ancestor_of_main` is correct. Missing registry or missing rev still errors or reports pending review.

### Drift diff owned preview (`examine_owned_update_preview`)

Discarding materialize errors diffs installation against an **empty** temp tree, producing a dramatic but wrong “what update would take” section while stale-lock row may still appear from `classify_owned_stale_lock`.

**Recommendation:** Omit the main preview section on materialize failure and add a one-line note; or reuse the same warning key as stale-lock classification.

### VCS helpers

- **`fetch_remote`:** Skips with warn when no remote; when remote exists but fetch fails, failure is ignored — stale ancestry / branch checks may use stale refs with no signal. **Recommend** one `soft_warn` per repo per process on fetch failure.
- **`list_paths_at_rev` / `materialize_tree_at_rev`:** Helpers return errors; issue is caller swallowing (above).

## Testing strategy

Prefer **simulated VCS/probe failure** over only happy-path fixtures:

1. **Owned stale lock:** Mock or inject failing `materialize_tree_at_rev` (unit test hook or temp repo with invalid rev) and assert stderr warning or soft row once z-tbd residual fix lands; jj cross-cwd covered by `owned_stale_lock_jj_cross_cwd_drift_diff` (**z-coa**).
2. **Tool currency:** Catalog `cmd:` whose `|version:` subprocess exits non-zero → expect warning or `ToolCurrency`-class signal, not empty drift.
3. **Drift diff preview:** Force materialize failure → preview section absent or explicit note, not full-tree delete diff.
4. **fetch_remote:** Fixture repo with broken remote URL or `git` failure → expect single soft warning (after fetch fix bead).

Use `vcs_ops::soft_warn_messages_for_test()` where warnings are the chosen signal.

## Follow-up beads

Children of **z-4ib**:

| ID | Title |
|----|--------|
| **z-4ib.1** | Warn on tool-currency probe failure in drift |
| **z-4ib.2** | Soft-warn when owned stale-lock materialize fails |
| **z-4ib.3** | Drift diff: skip owned main preview on materialize failure |
| **z-4ib.4** | Soft-warn when library `fetch_remote` fails |