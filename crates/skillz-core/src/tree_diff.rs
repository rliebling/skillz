//! Unified diffs between skill trees on disk (read-only examine).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use similar::{ChangeTag, TextDiff};

use crate::skill;
use crate::Result;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct DiffStat {
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
}

impl DiffStat {
    pub fn summary(&self) -> String {
        format!(
            "{} file{} changed, {} insertion(+), {} deletion(-)",
            self.files_changed,
            if self.files_changed == 1 { "" } else { "s" },
            self.insertions,
            self.deletions
        )
    }
}

/// Compare two skill directories. When `full_patch` is false, returns a stat summary only.
pub fn diff_skill_trees(
    left: &Path,
    right: &Path,
    left_label: &str,
    right_label: &str,
    full_patch: bool,
) -> Result<(String, DiffStat)> {
    if !left.is_dir() && !right.is_dir() {
        return Ok((
            "(both trees missing)".into(),
            DiffStat::default(),
        ));
    }
    let left_files = if left.is_dir() {
        skill::list_files_for_diff(left)?
    } else {
        Vec::new()
    };
    let right_files = if right.is_dir() {
        skill::list_files_for_diff(right)?
    } else {
        Vec::new()
    };
    let all: BTreeSet<&str> = left_files
        .iter()
        .chain(right_files.iter())
        .map(|s| s.as_str())
        .collect();

    let mut stat = DiffStat::default();
    let mut chunks = Vec::new();

    for rel in all {
        let l_path = left.join(rel);
        let r_path = right.join(rel);
        let l = read_text_opt(&l_path);
        let r = read_text_opt(&r_path);
        if l == r {
            continue;
        }
        stat.files_changed += 1;
        let l_text = l.unwrap_or_default();
        let r_text = r.unwrap_or_default();
        let file_stat = count_line_changes(&l_text, &r_text);
        stat.insertions += file_stat.0;
        stat.deletions += file_stat.1;
        if full_patch {
            chunks.push(unified_file_diff(
                rel,
                &l_text,
                &r_text,
                left_label,
                right_label,
            ));
        }
    }

    let body = if full_patch {
        if chunks.is_empty() {
            "(no file differences)".into()
        } else {
            chunks.join("\n")
        }
    } else if stat.files_changed == 0 {
        "(no file differences)".into()
    } else {
        stat.summary()
    };
    Ok((body, stat))
}

fn read_text_opt(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn count_line_changes(old: &str, new: &str) -> (usize, usize) {
    let diff = TextDiff::from_lines(old, new);
    let mut ins = 0;
    let mut del = 0;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => ins += 1,
            ChangeTag::Delete => del += 1,
            ChangeTag::Equal => {}
        }
    }
    (ins, del)
}

fn unified_file_diff(path: &str, old: &str, new: &str, old_label: &str, new_label: &str) -> String {
    let diff = TextDiff::from_lines(old, new);
    let mut out = format!("--- a/{path}\t{old_label}\n+++ b/{path}\t{new_label}\n");
    for change in diff.iter_all_changes() {
        let sign = match change.tag() {
            ChangeTag::Delete => "-",
            ChangeTag::Insert => "+",
            ChangeTag::Equal => " ",
        };
        out.push_str(sign);
        out.push_str(change.value());
        if !change.value().ends_with('\n') {
            out.push('\n');
        }
    }
    out
}