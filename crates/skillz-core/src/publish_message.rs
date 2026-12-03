//! Default VCS messages for `publish` when `-m` is omitted.

/// Maximum length of the commit/PR subject line (first line), including prefix.
pub const PUBLISH_TITLE_MAX_LEN: usize = 72;

const PREFIX: &str = "skillz publish: ";

/// Subject line for a publish commit or PR title.
pub fn publish_commit_title(names: &[impl AsRef<str>]) -> String {
    if names.is_empty() {
        return "skillz publish".into();
    }
    let names: Vec<&str> = names.iter().map(|n| n.as_ref()).collect();
    let joined = names.join(", ");
    let full = format!("{PREFIX}{joined}");
    if full.len() <= PUBLISH_TITLE_MAX_LEN {
        return full;
    }
    truncate_publish_title(&names)
}

/// Full commit message: title only when short; title + body listing all skills when truncated.
pub fn default_publish_commit_message(names: &[impl AsRef<str>]) -> String {
    let title = publish_commit_title(names);
    if names.is_empty() {
        return title;
    }
    let names: Vec<&str> = names.iter().map(|n| n.as_ref()).collect();
    let joined = names.join(", ");
    let one_line = format!("{PREFIX}{joined}");
    if one_line.len() <= PUBLISH_TITLE_MAX_LEN {
        return one_line;
    }
    let body = names.join("\n");
    format!("{title}\n\nSkills:\n{body}")
}

fn truncate_publish_title(names: &[&str]) -> String {
    let n = names.len();
    for count in (1..=n).rev() {
        let rest = n - count;
        let suffix = if rest > 0 {
            format!(", (+{rest} more)")
        } else {
            String::new()
        };
        let title = format!("{PREFIX}{}{suffix}", names[..count].join(", "));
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
        .saturating_sub(PREFIX.len())
        .saturating_sub(suffix.len());
    let name = names[0];
    if name.len() <= budget {
        return format!("{PREFIX}{name}{suffix}");
    }
    let trimmed = trim_to_char_budget(name, budget.saturating_sub(1));
    format!("{PREFIX}{trimmed}…{suffix}")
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
    fn title_empty_names() {
        assert_eq!(publish_commit_title(&[] as &[String]), "skillz publish");
    }

    #[test]
    fn title_single_skill() {
        assert_eq!(
            publish_commit_title(&["grilling"]),
            "skillz publish: grilling"
        );
    }

    #[test]
    fn title_few_skills_one_line() {
        assert_eq!(
            publish_commit_title(&["grilling", "domain-modeling"]),
            "skillz publish: grilling, domain-modeling"
        );
    }

    #[test]
    fn title_truncates_with_more_suffix() {
        let names: Vec<String> = (0..12)
            .map(|i| format!("skill-with-a-long-name-{i}"))
            .collect();
        let title = publish_commit_title(&names);
        assert!(title.len() <= PUBLISH_TITLE_MAX_LEN);
        assert!(title.contains("(+"));
        assert!(title.ends_with("more)"));
    }

    #[test]
    fn commit_short_is_title_only() {
        let msg = default_publish_commit_message(&["a", "b"]);
        assert_eq!(msg, "skillz publish: a, b");
        assert!(!msg.contains('\n'));
    }

    #[test]
    fn commit_long_includes_body_list() {
        let names: Vec<String> = (0..8)
            .map(|i| format!("wiki-skill-number-{i}"))
            .collect();
        let msg = default_publish_commit_message(&names);
        let (first, rest) = msg.split_once("\n\n").expect("body");
        assert!(first.len() <= PUBLISH_TITLE_MAX_LEN);
        assert!(rest.starts_with("Skills:\n"));
        for name in &names {
            assert!(msg.contains(name.as_str()));
        }
    }
}