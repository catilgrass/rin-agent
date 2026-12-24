//! Input queue rules: `;;` breakpoints and `/keep` targets.

/// Separator between queued segments.
pub const BREAKPOINT: &str = ";;";
/// Prefix that keeps a segment in the queue after it is sent.
pub const KEEP_PREFIX: &str = "/keep";
/// Backslash that escapes one character of a queue token so it stays literal.
const ESCAPE: u8 = b'\\';

/// One queue segment to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadSegment {
    /// Text sent to the model, with `/keep` stripped and escape backslashes removed.
    pub text: String,
    /// Whether this segment is a `/keep` target that stays in the queue.
    pub is_keep: bool,
}

/// Returns whether the queue has at least one non-empty segment.
#[must_use]
pub fn has_segment(input: &str) -> bool {
    segments(input).any(|segment| !segment.trim().is_empty())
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
    let queued = segments(input)
        .filter(|segment| !segment.trim().is_empty())
        .count();
    queued > 1 || ends_with_breakpoint(input)
}

/// Returns whether a queue segment is a `/keep` target with text after it.
#[must_use]
pub fn is_keep_segment(segment: &str) -> bool {
    keep_target(segment.trim()).is_some()
}

/// Returns the byte offset of the first `;;` at or after `from` that no
/// backslash escapes.
///
/// A backslash directly before the first semicolon escapes the breakpoint, so
/// `\;;` is sent literally as `;;` instead of splitting the queue.
#[must_use]
pub fn find_breakpoint(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let end = bytes.len().saturating_sub(1);
    (from..end)
        .find(|&index| bytes[index] == b';' && bytes[index + 1] == b';' && !escaped(bytes, index))
}

/// Iterates the raw text between unescaped `;;` breakpoints.
///
/// Escaped breakpoints stay inside their segment, and empty segments between
/// two breakpoints are yielded as empty slices.
pub fn segments(input: &str) -> impl Iterator<Item = &str> + '_ {
    let mut rest = Some(input);
    std::iter::from_fn(move || {
        let current = rest?;
        if let Some(index) = find_breakpoint(current, 0) {
            rest = Some(current.get(index + BREAKPOINT.len()..).unwrap_or(""));
            Some(current.get(..index).unwrap_or(""))
        } else {
            rest = None;
            Some(current)
        }
    })
}

/// Takes the head segment of the queue and returns it with the remaining queue.
///
/// Empty leading segments are skipped. A `/keep` segment stays at the head, so
/// the remaining queue equals the original input. Escaped `;;` and `/keep`
/// tokens are unescaped in the returned text.
#[must_use]
pub fn take_lead(input: &str) -> Option<(LeadSegment, String)> {
    let mut search = input.trim_start();
    loop {
        if search.trim().is_empty() {
            return None;
        }
        let (head_raw, after_raw) = find_breakpoint(search, 0).map_or((search, ""), |index| {
            (
                search.get(..index).unwrap_or(""),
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
                    text: unescape(target.trim()),
                    is_keep: true,
                },
                input.to_string(),
            ));
        }
        return Some((
            LeadSegment {
                text: unescape(head),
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

const fn escaped(bytes: &[u8], index: usize) -> bool {
    index > 0 && bytes[index - 1] == ESCAPE
}

fn ends_with_breakpoint(input: &str) -> bool {
    let trimmed = input.trim_end();
    let bytes = trimmed.as_bytes();
    bytes.len() >= BREAKPOINT.len()
        && trimmed.ends_with(BREAKPOINT)
        && !escaped(bytes, bytes.len() - BREAKPOINT.len())
}

/// Removes the backslashes that escape `;;` and `/keep` tokens.
fn unescape(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some((end, true)) = match_escaped(rest, BREAKPOINT) {
            output.push_str(BREAKPOINT);
            rest = rest.get(end..).unwrap_or("");
            continue;
        }
        if let Some((end, true)) = match_escaped(rest, KEEP_PREFIX) {
            output.push_str(KEEP_PREFIX);
            rest = rest.get(end..).unwrap_or("");
            continue;
        }
        let Some(character) = rest.chars().next() else {
            break;
        };
        output.push(character);
        rest = rest.get(character.len_utf8()..).unwrap_or("");
    }
    output
}

/// Matches `token` at the start of `text`, allowing a backslash before any of
/// its characters, and reports the matched byte length and whether a backslash
/// appeared.
fn match_escaped(text: &str, token: &str) -> Option<(usize, bool)> {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut had_escape = false;
    for expected in token.bytes() {
        match bytes.get(index) {
            Some(&ESCAPE) if bytes.get(index + 1) == Some(&expected) => {
                had_escape = true;
                index += 2;
            }
            Some(&byte) if byte == expected => index += 1,
            _ => return None,
        }
    }
    Some((index, had_escape))
}

#[cfg(test)]
mod tests {
    use super::{
        BREAKPOINT, KEEP_PREFIX, LeadSegment, find_breakpoint, has_segment, is_keep_segment,
        segments, should_auto_send, take_lead,
    };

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
    fn sends_escaped_tokens_as_literal_text() {
        let (lead, rest) = take_lead("first \\;; second").expect("has a lead");
        assert_eq!(
            lead,
            LeadSegment {
                text: "first ;; second".to_string(),
                is_keep: false,
            }
        );
        assert_eq!(rest, "");

        let (lead, rest) = take_lead("a;\\;b;;c").expect("has a lead");
        assert_eq!(lead.text, "a;;b");
        assert_eq!(rest, "c");

        let (lead, rest) = take_lead("\\/keep goal").expect("has a lead");
        assert_eq!(
            lead,
            LeadSegment {
                text: "/keep goal".to_string(),
                is_keep: false,
            }
        );
        assert_eq!(rest, "");

        let (lead, rest) = take_lead("/k\\eep goal").expect("has a lead");
        assert_eq!(lead.text, "/keep goal");
        assert_eq!(rest, "");
    }

    #[test]
    fn keep_targets_unescape_their_text_and_stay() {
        let input = "/keep fix \\;; then";
        let (lead, rest) = take_lead(input).expect("has a lead");
        assert_eq!(
            lead,
            LeadSegment {
                text: "fix ;; then".to_string(),
                is_keep: true,
            }
        );
        assert_eq!(rest, input);
    }

    #[test]
    fn escaped_breakpoints_do_not_split_the_queue() {
        assert!(!should_auto_send("one \\;; two"));
        assert!(!should_auto_send("finish\\;;"));
        assert!(should_auto_send("one \\;; two;;three"));
        assert!(has_segment("\\;;"));
        assert_eq!(
            segments("a\\;;b;;c").collect::<Vec<_>>(),
            vec!["a\\;;b", "c"]
        );
        assert_eq!(find_breakpoint("a\\;;b;;c", 0), Some(5));
        assert!(is_keep_segment("/keep goal"));
        assert!(!is_keep_segment("\\/keep goal"));
    }

    #[test]
    fn constants_match_the_spec() {
        assert_eq!(BREAKPOINT, ";;");
        assert_eq!(KEEP_PREFIX, "/keep");
    }
}
