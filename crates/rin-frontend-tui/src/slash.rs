//! Slash-command candidates and token replacement for the main input.
//!
//! The menu is local UI state; the backend only sees the completed queue text.

use std::ops::Range;

use rin_core::SkillSummary;

use crate::content::slash_query;

/// One command offered by the leading slash completion menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCandidate {
    /// Inserted token including its leading slash.
    pub label: String,
    /// One-line explanation shown beside the token.
    pub detail: String,
}

/// Completion state computed from the input text and cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashMenu {
    /// Byte range of the command token in the input text.
    pub range: Range<usize>,
    /// Text after the leading slash.
    pub query: String,
    /// Candidates matching the query.
    pub candidates: Vec<SlashCandidate>,
    /// Selected candidate index clamped to the list.
    pub selected: usize,
}

/// Builds completion candidates for a slash query.
#[must_use]
pub fn candidates(skills: &[SkillSummary], query: &str) -> Vec<SlashCandidate> {
    let query = query.to_lowercase();
    let matches_query = |name: &str| name.to_lowercase().starts_with(&query);
    let mut candidates = Vec::new();
    if matches_query("keep") {
        candidates.push(SlashCandidate {
            label: "/keep".to_string(),
            detail: "Keep the segment in the queue after sending".to_string(),
        });
    }
    for skill in skills {
        let name = skill.name.trim();
        if name.is_empty()
            || name.eq_ignore_ascii_case("keep")
            || name.eq_ignore_ascii_case("compact")
            || name.eq_ignore_ascii_case("quit")
            || !matches_query(name)
        {
            continue;
        }
        let detail = skill.description.trim();
        candidates.push(SlashCandidate {
            label: format!("/{name}"),
            detail: if detail.is_empty() {
                "Inject this skill".to_string()
            } else {
                detail.to_string()
            },
        });
    }
    if matches_query("compact") {
        candidates.push(SlashCandidate {
            label: "/compact".to_string(),
            detail: "Compact the conversation into a new session".to_string(),
        });
    }
    if matches_query("quit") {
        candidates.push(SlashCandidate {
            label: "/quit".to_string(),
            detail: "Quit the frontend".to_string(),
        });
    }
    candidates
}

/// Computes the visible slash menu, honoring dismissal and the selected index.
#[must_use]
pub fn menu_for(
    skills: &[SkillSummary],
    text: &str,
    cursor_byte: usize,
    selected: usize,
    dismissed: bool,
) -> Option<SlashMenu> {
    if dismissed {
        return None;
    }
    let query = slash_query(text, cursor_byte)?;
    let candidates = candidates(skills, &query.query);
    if candidates.is_empty() {
        return None;
    }
    let selected = selected.min(candidates.len() - 1);
    Some(SlashMenu {
        range: query.range,
        query: query.query,
        candidates,
        selected,
    })
}

/// Returns whether the typed token exactly names one candidate.
#[must_use]
pub fn is_exact_match(menu: &SlashMenu, text: &str) -> bool {
    let typed = text
        .get(menu.range.clone())
        .unwrap_or_default()
        .strip_prefix('/')
        .unwrap_or_default();
    !typed.is_empty()
        && menu.candidates.iter().any(|candidate| {
            candidate
                .label
                .strip_prefix('/')
                .is_some_and(|name| name.eq_ignore_ascii_case(typed))
        })
}

/// Replaces the command token with `label` and returns the new text and byte cursor.
#[must_use]
pub fn accept_candidate(text: &str, range: &Range<usize>, label: &str) -> (String, usize) {
    let mut end = range.end.min(text.len());
    if let Some(rest) = text.get(end..)
        && let Some(ch) = rest.chars().next()
        && ch.is_whitespace()
    {
        end += ch.len_utf8();
    }
    let inserted = format!("{label} ");
    let mut updated = String::with_capacity(text.len() + inserted.len());
    updated.push_str(text.get(..range.start).unwrap_or_default());
    updated.push_str(&inserted);
    updated.push_str(text.get(end..).unwrap_or_default());
    let cursor = range.start + inserted.len();
    (updated, cursor)
}

#[cfg(test)]
mod tests {
    use super::{accept_candidate, candidates, is_exact_match, menu_for};
    use rin_core::SkillSummary;
    use std::path::PathBuf;

    fn skills() -> Vec<SkillSummary> {
        vec![
            SkillSummary {
                name: "bsc".to_string(),
                description: "BSC compiler".to_string(),
                path: PathBuf::from("bsc/SKILL.md"),
            },
            SkillSummary {
                name: "compact".to_string(),
                description: "Shadowed by the built-in".to_string(),
                path: PathBuf::from("compact/SKILL.md"),
            },
            SkillSummary {
                name: "keep".to_string(),
                description: "Shadowed by the built-in".to_string(),
                path: PathBuf::from("keep/SKILL.md"),
            },
            SkillSummary {
                name: "quit".to_string(),
                description: "Shadowed by the built-in".to_string(),
                path: PathBuf::from("quit/SKILL.md"),
            },
        ]
    }

    #[test]
    fn lists_builtins_and_skills_in_order() {
        let labels: Vec<String> = candidates(&skills(), "")
            .into_iter()
            .map(|candidate| candidate.label)
            .collect();
        assert_eq!(labels, vec!["/keep", "/bsc", "/compact", "/quit"]);
        let filtered: Vec<String> = candidates(&skills(), "CO")
            .into_iter()
            .map(|candidate| candidate.label)
            .collect();
        assert_eq!(filtered, vec!["/compact"]);
        let quitting: Vec<String> = candidates(&skills(), "Q")
            .into_iter()
            .map(|candidate| candidate.label)
            .collect();
        assert_eq!(quitting, vec!["/quit"]);
    }

    #[test]
    fn computes_menu_and_exact_match() {
        let menu = menu_for(&skills(), "/com", 4, 2, false).expect("menu is visible");
        assert_eq!(menu.range, 0..4);
        assert_eq!(menu.selected, 0);
        let exact = menu_for(&skills(), "/compact", 8, 0, false).expect("exact menu");
        assert!(is_exact_match(&exact, "/compact"));
        assert!(!is_exact_match(&menu, "/com"));
        assert!(menu_for(&skills(), "/com", 4, 0, true).is_none());
        assert!(menu_for(&skills(), "/unknown", 8, 0, false).is_none());
    }

    #[test]
    fn accepts_candidate_and_consumes_one_space() {
        let (updated, cursor) = accept_candidate("  /com rest", &(2..6), "/compact");
        assert_eq!(updated, "  /compact rest");
        assert_eq!(cursor, 2 + "/compact ".len());
        let (at_end, cursor) = accept_candidate("/b", &(0..2), "/bsc");
        assert_eq!(at_end, "/bsc ");
        assert_eq!(cursor, at_end.len());
    }
}
