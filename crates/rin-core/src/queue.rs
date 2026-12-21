//! Input queue rules: `;;` breakpoints and `/keep` targets.

/// Separator between queued segments.
pub const BREAKPOINT: &str = ";;";
/// Prefix that keeps a segment in the queue after it is sent.
pub const KEEP_PREFIX: &str = "/keep";

/// One queue segment to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadSegment {
    /// Text sent to the model, with `/keep` stripped.
    pub text: String,
    /// Whether this segment is a `/keep` target that stays in the queue.
    pub is_keep: bool,
}

/// Returns whether the queue has at least one non-empty segment.
#[must_use]
pub fn has_segment(input: &str) -> bool {
    input
        .split(BREAKPOINT)
        .any(|segment| !segment.trim().is_empty())
}

/// Returns whether the queue should send its head automatically after a round.
///
/// A single message without a breakpoint waits for the user. A queue continues
/// only while another non-empty segment follows, or when the text explicitly
/// ends with a breakpoint. A `/keep` head repeats without that restriction.
#[must_use]
pub fn should_auto_send(input: &str) -> bool {
    let Some((lead, _)) = take_lead(input) else {
        return false;
    };
    if lead.is_keep {
        return true;
    }
    let segments = input
        .split(BREAKPOINT)
        .filter(|segment| !segment.trim().is_empty())
        .count();
    segments > 1 || input.trim_end().ends_with(BREAKPOINT)
}

/// Takes the head segment of the queue and returns it with the remaining queue.
///
/// Empty leading segments are skipped. A `/keep` segment stays at the head, so
/// the remaining queue equals the original input.
#[must_use]
pub fn take_lead(input: &str) -> Option<(LeadSegment, String)> {
    let mut search = input.trim_start();
    loop {
        if search.trim().is_empty() {
            return None;
        }
        let (head_raw, after_raw) = search.find(BREAKPOINT).map_or((search, ""), |index| {
            (
                &search[..index],
                search.get(index + BREAKPOINT.len()..).unwrap_or(""),
            )
        });
        let head = head_raw.trim();
        if head.is_empty() {
            search = after_raw.trim_start();
            continue;
        }
        if let Some(target) = keep_target(head) {
            return Some((
                LeadSegment {
                    text: target.trim().to_string(),
                    is_keep: true,
                },
                input.to_string(),
            ));
        }
        return Some((
            LeadSegment {
                text: head.to_string(),
                is_keep: false,
            },
            after_raw.trim_start().to_string(),
        ));
    }
}

fn keep_target(head: &str) -> Option<&str> {
    let rest = head.strip_prefix(KEEP_PREFIX)?;
    if rest.starts_with(char::is_whitespace) && !rest.trim().is_empty() {
        Some(rest)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{BREAKPOINT, KEEP_PREFIX, LeadSegment, has_segment, should_auto_send, take_lead};

    #[test]
    fn detects_sendable_segments() {
        assert!(!has_segment(""));
        assert!(!has_segment("   \n  "));
        assert!(!has_segment(";;"));
        assert!(has_segment("hello"));
        assert!(has_segment(";;hello"));
        assert!(has_segment("/keep ongoing"));
    }

    #[test]
    fn takes_the_head_and_keeps_the_rest() {
        let (lead, rest) = take_lead("first;;second;;third").expect("has a lead");
        assert_eq!(
            lead,
            LeadSegment {
                text: "first".to_string(),
                is_keep: false,
            }
        );
        assert_eq!(rest, "second;;third");

        let (lead, rest) = take_lead("first;;\nsecond").expect("has a lead");
        assert_eq!(lead.text, "first");
        assert_eq!(rest, "second");
    }

    #[test]
    fn skips_empty_leading_segments() {
        let (lead, rest) = take_lead(";;\n  ;; real;;later").expect("has a lead");
        assert_eq!(lead.text, "real");
        assert_eq!(rest, "later");
    }

    #[test]
    fn keep_segments_keep_the_original_queue() {
        let input = "before;; /keep keep this";
        let (lead, rest) = take_lead(input).expect("has a lead");
        assert_eq!(lead.text, "before");
        assert_eq!(rest, "/keep keep this");
    }

    #[test]
    fn keep_head_is_sent_without_the_prefix_and_stays() {
        let input = "/keep  keep going;;later";
        let (lead, rest) = take_lead(input).expect("has a lead");
        assert_eq!(
            lead,
            LeadSegment {
                text: "keep going".to_string(),
                is_keep: true,
            }
        );
        assert_eq!(rest, input);
    }

    #[test]
    fn only_marks_keep_with_a_target() {
        let (lead, _) = take_lead("/keepgoing").expect("has a lead");
        assert!(!lead.is_keep);
        assert_eq!(lead.text, "/keepgoing");

        let (lead, _) = take_lead("/keep").expect("has a lead");
        assert!(!lead.is_keep);
        assert_eq!(lead.text, "/keep");
    }

    #[test]
    fn auto_sends_only_queued_segments() {
        assert!(!should_auto_send(""));
        assert!(!should_auto_send("one message"));
        assert!(!should_auto_send(";;second"));
        assert!(should_auto_send("first;;second"));
        assert!(should_auto_send("finish;;"));
        assert!(should_auto_send("finish;;\n"));
        assert!(should_auto_send("/keep goal"));
        assert!(should_auto_send("/keep goal;;later"));
        assert!(!should_auto_send("/keep"));
        assert!(!should_auto_send("/keepgoing"));
    }

    #[test]
    fn constants_match_the_spec() {
        assert_eq!(BREAKPOINT, ";;");
        assert_eq!(KEEP_PREFIX, "/keep");
    }
}
