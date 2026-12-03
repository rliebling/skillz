//! Default VCS messages for `publish` when `-m` is omitted.

/// Maximum length of the commit/PR subject line (first line), including prefix.
pub const PUBLISH_TITLE_MAX_LEN: usize = 72;

/// One skill in a publish batch (`created` = new Catalog Entry, else update).
pub type PublishSkillChange<'a> = (&'a str, bool);

fn split_changes<'a>(changes: &'a [PublishSkillChange<'a>]) -> (Vec<&'a str>, Vec<&'a str>) {
    let mut add = Vec::new();
    let mut update = Vec::new();
    for (name, created) in changes {
        if *created {
            add.push(*name);
        } else {
            update.push(*name);
        }
    }
    (add, update)
}

fn format_full_title(add: &[&str], update: &[&str]) -> String {
    match (add.is_empty(), update.is_empty()) {
        (true, true) => "skillz publish".into(),
        (false, true) => format!("skillz publish (add): {}", add.join(", ")),
        (true, false) => format!("skillz publish (update): {}", update.join(", ")),
        (false, false) => format!(
            "skillz publish: add {}; update {}",
            add.join(", "),
            update.join(", ")
        ),
    }
}

/// Subject line for a publish commit or PR title.
pub fn publish_commit_title(changes: &[PublishSkillChange<'_>]) -> String {
    let (add, update) = split_changes(changes);
    let full = format_full_title(&add, &update);
    if full.len() <= PUBLISH_TITLE_MAX_LEN {
        return full;
    }
    truncate_publish_title(&add, &update)
}

/// Full commit message: title only when short; title + body listing skills when truncated.
pub fn default_publish_commit_message(changes: &[PublishSkillChange<'_>]) -> String {
    let (add, update) = split_changes(changes);
    let full = format_full_title(&add, &update);
    if changes.is_empty() || full.len() <= PUBLISH_TITLE_MAX_LEN {
        return full;
    }
    let title = truncate_publish_title(&add, &update);
    format!("{title}\n\n{}", format_skill_body(&add, &update))
}

/// PR/MR description with every skill listed under Add / Update.
pub fn publish_pr_body(changes: &[PublishSkillChange<'_>]) -> String {
    let (add, update) = split_changes(changes);
    let mut out = String::from("Created by skillz publish (review Library).\n\n");
    out.push_str(&format_skill_body(&add, &update));
    out
}

fn format_skill_body(add: &[&str], update: &[&str]) -> String {
    let mut sections = Vec::new();
    if !add.is_empty() {
        let lines: Vec<String> = add.iter().map(|n| format!("- {n}")).collect();
        sections.push(format!("Add:\n{}", lines.join("\n")));
    }
    if !update.is_empty() {
        let lines: Vec<String> = update.iter().map(|n| format!("- {n}")).collect();
        sections.push(format!("Update:\n{}", lines.join("\n")));
    }
    if sections.is_empty() {
        return "(no skills)".into();
    }
    sections.join("\n\n")
}

fn truncate_publish_title(add: &[&str], update: &[&str]) -> String {
    match (add.is_empty(), update.is_empty()) {
        (false, true) => truncate_homogeneous("skillz publish (add): ", add),
        (true, false) => truncate_homogeneous("skillz publish (update): ", update),
        (false, false) => format!(
            "skillz publish: add {} skill(s); update {} skill(s)",
            add.len(),
            update.len()
        ),
        (true, true) => "skillz publish".into(),
    }
}

fn truncate_homogeneous(prefix: &str, names: &[&str]) -> String {
    let n = names.len();
    for count in (1..=n).rev() {
        let rest = n - count;
        let suffix = if rest > 0 {
            format!(", (+{rest} more)")
        } else {
            String::new()
        };
        let title = format!("{prefix}{}{suffix}", names[..count].join(", "));
        if title.len() <= PUBLISH_TITLE_MAX_LEN {
            return title;
        }
    }
    let rest = n.saturating_sub(1);
    let suffix = if rest > 0 {
        format!(", (+{rest} more)")
    } else {
        String::new()
    };
    let budget = PUBLISH_TITLE_MAX_LEN
        .saturating_sub(prefix.len())
        .saturating_sub(suffix.len());
    let name = names[0];
    if name.len() <= budget {
        return format!("{prefix}{name}{suffix}");
    }
    let trimmed = trim_to_char_budget(name, budget.saturating_sub(1));
    format!("{prefix}{trimmed}…{suffix}")
}

fn trim_to_char_budget(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_empty() {
        assert_eq!(publish_commit_title(&[]), "skillz publish");
    }

    #[test]
    fn title_add_only() {
        assert_eq!(
            publish_commit_title(&[("grilling", true)]),
            "skillz publish (add): grilling"
        );
    }

    #[test]
    fn title_update_only() {
        assert_eq!(
            publish_commit_title(&[("wiki-ingest", false)]),
            "skillz publish (update): wiki-ingest"
        );
    }

    #[test]
    fn title_mixed_short() {
        assert_eq!(
            publish_commit_title(&[("a", true), ("b", false)]),
            "skillz publish: add a; update b"
        );
    }

    #[test]
    fn title_update_truncates() {
        let names: Vec<String> = (0..12)
            .map(|i| format!("skill-with-a-long-name-{i}"))
            .collect();
        let changes: Vec<_> = names.iter().map(|n| (n.as_str(), false)).collect();
        let title = publish_commit_title(&changes);
        assert!(title.len() <= PUBLISH_TITLE_MAX_LEN);
        assert!(title.starts_with("skillz publish (update):"));
        assert!(title.contains("(+"));
    }

    #[test]
    fn commit_short_no_body() {
        let msg = default_publish_commit_message(&[("a", true), ("b", true)]);
        assert_eq!(msg, "skillz publish (add): a, b");
        assert!(!msg.contains('\n'));
    }

    #[test]
    fn commit_long_has_sectioned_body() {
        let names: Vec<String> = (0..8)
            .map(|i| format!("wiki-skill-number-{i}"))
            .collect();
        let changes: Vec<_> = names.iter().map(|n| (n.as_str(), false)).collect();
        let msg = default_publish_commit_message(&changes);
        assert!(msg.contains("Update:\n"));
        for name in &names {
            assert!(msg.contains(name.as_str()));
        }
    }

    #[test]
    fn pr_body_lists_add_and_update() {
        let body = publish_pr_body(&[("new-one", true), ("existing", false)]);
        assert!(body.contains("Created by skillz publish"));
        assert!(body.contains("Add:\n- new-one"));
        assert!(body.contains("Update:\n- existing"));
    }
}