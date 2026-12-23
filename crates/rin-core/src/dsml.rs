//! Streaming filter for `DeepSeek` DSML tool-call markup that leaks into content.

use serde_json::{Map, Value};

/// Fullwidth vertical bar framing `DeepSeek` special markers.
const MARKER: &str = "\u{ff5c}DSML\u{ff5c}";
const OPEN: &str = "<\u{ff5c}DSML\u{ff5c}";
const CLOSE: &str = "</\u{ff5c}DSML\u{ff5c}";

/// One piece produced by [`DsmlFilter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DsmlEvent {
    /// Plain text that is safe to show or send to the model.
    Text(String),
    /// A tool call whose invoke block opened, announced before its arguments finish.
    ToolCallStart {
        /// Tool name from the `invoke` tag.
        name: String,
    },
    /// A complete tool call recovered from DSML markup.
    ToolCall {
        /// Tool name from the `invoke` tag.
        name: String,
        /// JSON object text with the tool arguments.
        arguments: String,
    },
}

/// Incremental filter that recovers DSML tool calls and removes stray markup.
pub struct DsmlFilter {
    pending: String,
    parse_tool_calls: bool,
    saw_markup: bool,
    /// Whether the invoke block at the pending cursor already announced its start.
    announced_invoke: bool,
}

impl DsmlFilter {
    /// Creates a filter. When `parse_tool_calls` is false, complete invoke blocks
    /// are dropped instead of emitted as tool calls.
    #[must_use]
    pub const fn new(parse_tool_calls: bool) -> Self {
        Self {
            pending: String::new(),
            parse_tool_calls,
            saw_markup: false,
            announced_invoke: false,
        }
    }

    /// Appends a streamed content chunk and returns the events completed by it.
    #[must_use]
    pub fn push(&mut self, chunk: &str) -> Vec<DsmlEvent> {
        self.pending.push_str(chunk);
        self.drain(false)
    }

    /// Finishes the stream and releases any held text with DSML tags removed.
    #[must_use]
    pub fn finish(&mut self) -> Vec<DsmlEvent> {
        self.drain(true)
    }

    fn drain(&mut self, eof: bool) -> Vec<DsmlEvent> {
        let mut events = Vec::new();
        let mut text = String::new();
        let mut cursor = 0_usize;
        let mut saw_markup = self.saw_markup;
        loop {
            let rest = &self.pending[cursor..];
            let Some(rel) = find_marker(rest) else {
                let keep = if eof { 0 } else { partial_marker_len(rest) };
                let emit_len = rest.len() - keep;
                push_text(&mut text, &rest[..emit_len], saw_markup);
                cursor += emit_len;
                break;
            };
            push_text(&mut text, &rest[..rel], true);
            cursor += rel;
            let tag_start = cursor;
            let tag_rest = &self.pending[tag_start..];
            let Some(tag_end) = tag_rest.find('>') else {
                if eof {
                    cursor = self.pending.len();
                    saw_markup = true;
                }
                break;
            };
            let tag_text = &tag_rest[..=tag_end];
            let Some(tag) = parse_tag(tag_text) else {
                cursor = tag_start + tag_text.len();
                saw_markup = true;
                continue;
            };
            saw_markup = true;
            cursor = tag_start + tag_text.len();
            if !tag.closing && tag.name == "invoke" {
                if !self.finish_invoke(&mut cursor, tag_start, &tag, &mut text, &mut events, eof) {
                    break;
                }
            } else if !tag.closing && tag.name == "parameter" {
                let inner_start = cursor;
                if let Some((close_start, close_len)) =
                    find_closing_tag(&self.pending[inner_start..], "parameter")
                {
                    cursor = inner_start + close_start + close_len;
                } else if eof {
                    cursor = self.pending.len();
                } else {
                    cursor = tag_start;
                    break;
                }
            }
        }
        self.saw_markup = saw_markup;
        if cursor > 0 {
            self.pending.drain(..cursor);
        }
        flush_text(&mut text, &mut events);
        events
    }

    fn finish_invoke(
        &mut self,
        cursor: &mut usize,
        tag_start: usize,
        tag: &DsmlTag,
        text: &mut String,
        events: &mut Vec<DsmlEvent>,
        eof: bool,
    ) -> bool {
        let Some(name) = get_attribute(&tag.attributes, "name").filter(|name| !name.is_empty())
        else {
            return true;
        };
        if self.parse_tool_calls && !self.announced_invoke {
            flush_text(text, events);
            events.push(DsmlEvent::ToolCallStart { name: name.clone() });
            self.announced_invoke = true;
        }
        let inner_start = *cursor;
        if let Some((close_start, close_len)) =
            find_closing_tag(&self.pending[inner_start..], "invoke")
        {
            let inner = &self.pending[inner_start..inner_start + close_start];
            *cursor = inner_start + close_start + close_len;
            self.announced_invoke = false;
            if self.parse_tool_calls {
                flush_text(text, events);
                events.push(DsmlEvent::ToolCall {
                    name,
                    arguments: parse_arguments(inner),
                });
            }
            true
        } else if eof {
            let remainder = &self.pending[inner_start..];
            push_text(text, &strip_tags(remainder), true);
            *cursor = self.pending.len();
            self.announced_invoke = false;
            true
        } else {
            *cursor = tag_start;
            false
        }
    }
}

/// Removes DSML markup and complete invoke blocks from text.
#[must_use]
pub fn strip_dsml_markup(text: &str) -> String {
    let mut filter = DsmlFilter::new(false);
    let mut events = filter.push(text);
    events.extend(filter.finish());
    let mut out = String::new();
    for event in events {
        if let DsmlEvent::Text(chunk) = event {
            out.push_str(&chunk);
        }
    }
    out
}

struct DsmlTag {
    closing: bool,
    name: String,
    attributes: Vec<(String, String)>,
}

fn find_marker(text: &str) -> Option<usize> {
    let open = text.find(OPEN);
    let close = text.find(CLOSE);
    match (open, close) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn partial_marker_len(text: &str) -> usize {
    let max = OPEN.len().max(CLOSE.len()).min(text.len());
    let mut len = max;
    while len > 0 {
        let start = text.len() - len;
        if text.is_char_boundary(start) {
            let suffix = &text[start..];
            if OPEN.starts_with(suffix) || CLOSE.starts_with(suffix) {
                return len;
            }
        }
        len -= 1;
    }
    0
}

fn push_text(text: &mut String, segment: &str, drop_whitespace: bool) {
    if segment.is_empty() || (drop_whitespace && segment.trim().is_empty()) {
        return;
    }
    text.push_str(segment);
}

fn flush_text(text: &mut String, events: &mut Vec<DsmlEvent>) {
    if !text.is_empty() {
        events.push(DsmlEvent::Text(std::mem::take(text)));
    }
}

fn parse_tag(tag_text: &str) -> Option<DsmlTag> {
    let inner = tag_text.strip_prefix('<')?.strip_suffix('>')?.trim();
    let (closing, inner) = inner
        .strip_prefix('/')
        .map_or((false, inner), |rest| (true, rest.trim_start()));
    let inner = inner.strip_prefix(MARKER)?.trim_start();
    let name_end = inner.find(char::is_whitespace).unwrap_or(inner.len());
    let name = &inner[..name_end];
    if name.is_empty() {
        return None;
    }
    let attributes = parse_attributes(&inner[name_end..]);
    Some(DsmlTag {
        closing,
        name: name.to_string(),
        attributes,
    })
}

fn parse_attributes(mut rest: &str) -> Vec<(String, String)> {
    let mut attributes = Vec::new();
    loop {
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            break;
        }
        let Some(eq) = trimmed.find('=') else {
            let end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
            attributes.push((trimmed[..end].to_string(), String::new()));
            rest = &trimmed[end..];
            continue;
        };
        let key = trimmed[..eq].trim();
        if key.is_empty() || key.contains(char::is_whitespace) {
            let end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
            rest = &trimmed[end..];
            continue;
        }
        let after_eq = trimmed[eq + 1..].trim_start();
        let (value, consumed) = match after_eq.chars().next() {
            Some(quote @ ('"' | '\'')) => {
                let offset = quote.len_utf8();
                after_eq[offset..].find(quote).map_or_else(
                    || (after_eq[offset..].to_string(), after_eq.len()),
                    |end| {
                        (
                            after_eq[offset..offset + end].to_string(),
                            offset + end + offset,
                        )
                    },
                )
            }
            Some(_) => {
                let end = after_eq.find(char::is_whitespace).unwrap_or(after_eq.len());
                (after_eq[..end].to_string(), end)
            }
            None => (String::new(), 0),
        };
        attributes.push((key.to_string(), value));
        if consumed == 0 {
            break;
        }
        rest = &after_eq[consumed..];
    }
    attributes
}

fn get_attribute(attributes: &[(String, String)], key: &str) -> Option<String> {
    attributes
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.clone())
}

fn find_closing_tag(text: &str, name: &str) -> Option<(usize, usize)> {
    let mut offset = 0;
    while let Some(rel) = text[offset..].find(CLOSE) {
        let start = offset + rel;
        let after = &text[start..];
        let end = after.find('>')?;
        let tag_text = &after[..=end];
        if let Some(tag) = parse_tag(tag_text)
            && tag.closing
            && tag.name == name
        {
            return Some((start, tag_text.len()));
        }
        offset = start + tag_text.len();
    }
    None
}

fn parse_arguments(inner: &str) -> String {
    let mut arguments = Map::new();
    let mut rest = inner;
    let mut found = false;
    while let Some(rel) = find_marker(rest) {
        let after = &rest[rel..];
        let Some(end) = after.find('>') else {
            break;
        };
        let tag_text = &after[..=end];
        let Some(tag) = parse_tag(tag_text) else {
            rest = &after[tag_text.len()..];
            continue;
        };
        rest = &after[tag_text.len()..];
        if tag.closing || tag.name != "parameter" {
            continue;
        }
        let Some(name) = get_attribute(&tag.attributes, "name").filter(|name| !name.is_empty())
        else {
            continue;
        };
        let string_flag = get_attribute(&tag.attributes, "string");
        let Some((close_start, close_len)) = find_closing_tag(rest, "parameter") else {
            break;
        };
        let raw = &rest[..close_start];
        let value = parameter_value(raw, string_flag.as_deref());
        arguments.insert(name, value);
        found = true;
        rest = &rest[close_start + close_len..];
    }
    if !found {
        let trimmed = inner.trim();
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            arguments = map;
        }
    }
    let arguments = unwrap_nested_arguments(arguments);
    serde_json::to_string(&Value::Object(arguments)).unwrap_or_else(|_| "{}".to_string())
}

fn parameter_value(raw: &str, string_flag: Option<&str>) -> Value {
    if string_flag == Some("true") {
        return Value::String(raw.to_string());
    }
    serde_json::from_str(raw.trim()).unwrap_or_else(|_| Value::String(raw.to_string()))
}

fn unwrap_nested_arguments(arguments: Map<String, Value>) -> Map<String, Value> {
    if arguments.len() == 1 {
        for key in ["arguments", "input"] {
            if let Some(value) = arguments.get(key) {
                let unwrapped = match value {
                    Value::Object(map) => Some(map.clone()),
                    Value::String(text) => match serde_json::from_str::<Value>(text) {
                        Ok(Value::Object(map)) => Some(map),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(map) = unwrapped {
                    return map;
                }
            }
        }
    }
    arguments
}

fn strip_tags(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = find_marker(rest) {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(end) = after.find('>') {
            rest = &after[end + 1..];
        } else {
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::{DsmlEvent, DsmlFilter, strip_dsml_markup};
    use serde_json::{Value, json};

    fn run(chunks: &[&str], parse_tool_calls: bool) -> (String, Vec<(String, Value)>) {
        let mut filter = DsmlFilter::new(parse_tool_calls);
        let mut events = Vec::new();
        for chunk in chunks {
            events.extend(filter.push(chunk));
        }
        events.extend(filter.finish());
        let mut text = String::new();
        let mut calls = Vec::new();
        for event in events {
            match event {
                DsmlEvent::Text(chunk) => text.push_str(&chunk),
                DsmlEvent::ToolCallStart { .. } => {}
                DsmlEvent::ToolCall { name, arguments } => {
                    let parsed = serde_json::from_str(&arguments).expect("valid arguments");
                    calls.push((name, parsed));
                }
            }
        }
        (text, calls)
    }

    #[test]
    fn parses_wrapped_calls_with_typed_parameters() {
        let input = concat!(
            "<\u{ff5c}DSML\u{ff5c}tool_calls>\n",
            "<\u{ff5c}DSML\u{ff5c}invoke name=\"edit_file\">\n",
            "<\u{ff5c}DSML\u{ff5c}parameter name=\"path\" string=\"true\">src/a.rs</\u{ff5c}DSML\u{ff5c}parameter>\n",
            "<\u{ff5c}DSML\u{ff5c}parameter name=\"limit\" string=\"false\">5</\u{ff5c}DSML\u{ff5c}parameter>\n",
            "</\u{ff5c}DSML\u{ff5c}invoke>\n",
            "</\u{ff5c}DSML\u{ff5c}tool_calls>"
        );
        let (text, calls) = run(&[input], true);
        assert_eq!(text, "");
        assert_eq!(
            calls,
            vec![(
                "edit_file".to_string(),
                json!({"path": "src/a.rs", "limit": 5})
            )]
        );
    }

    #[test]
    fn announces_a_tool_call_before_its_arguments_finish() {
        let mut filter = DsmlFilter::new(true);
        let head = concat!(
            "<\u{ff5c}DSML\u{ff5c}invoke name=\"edit_file\">\n",
            "<\u{ff5c}DSML\u{ff5c}parameter name=\"path\" string=\"true\">src/a.rs</\u{ff5c}DSML\u{ff5c}parameter>"
        );
        assert_eq!(
            filter.push(head),
            vec![DsmlEvent::ToolCallStart {
                name: "edit_file".to_string(),
            }]
        );
        let tail = "</\u{ff5c}DSML\u{ff5c}invoke>";
        let events = filter.push(tail);
        assert!(events.iter().any(|event| {
            matches!(event, DsmlEvent::ToolCall { name, .. } if name == "edit_file")
        }));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, DsmlEvent::ToolCallStart { .. }))
        );
    }

    #[test]
    fn recovers_orphan_and_corrupted_wrappers() {
        let invoke = concat!(
            "<\u{ff5c}DSML\u{ff5c}invoke name=\"terminal\">",
            "<\u{ff5c}DSML\u{ff5c}parameter name=\"command\" string=\"true\">echo hi</\u{ff5c}DSML\u{ff5c}parameter>",
            "</\u{ff5c}DSML\u{ff5c}invoke>"
        );
        let cases = [
            invoke.to_string(),
            format!("{invoke}</\u{ff5c}DSML\u{ff5c}tool_calls>"),
            format!("<\u{ff5c}DSML\u{ff5c}toolcalls>\n{invoke}\n</\u{ff5c}DSML\u{ff5c}tool_calls>"),
            format!("<\u{ff5c}DSML\u{ff5c} calls>\n{invoke}\n</\u{ff5c}DSML\u{ff5c} calls>"),
        ];
        for input in cases {
            let (text, calls) = run(&[&input], true);
            assert_eq!(text, "", "unexpected text for {input}");
            assert_eq!(
                calls,
                vec![("terminal".to_string(), json!({"command": "echo hi"}))]
            );
        }
    }

    #[test]
    fn keeps_text_around_calls_and_strips_stray_closers() {
        let input = concat!(
            "Before\n",
            "<\u{ff5c}DSML\u{ff5c}tool_calls>",
            "<\u{ff5c}DSML\u{ff5c}invoke name=\"read_file\">",
            "<\u{ff5c}DSML\u{ff5c}parameter name=\"path\" string=\"true\">a.rs</\u{ff5c}DSML\u{ff5c}parameter>",
            "</\u{ff5c}DSML\u{ff5c}invoke>",
            "</\u{ff5c}DSML\u{ff5c}tool_calls>",
            "\nAfter\n",
            "</\u{ff5c}DSML\u{ff5c}invoke>\n",
            "</\u{ff5c}DSML\u{ff5c}tool_calls>\n"
        );
        let (text, calls) = run(&[input], true);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "read_file");
        assert!(text.contains("Before"), "text: {text:?}");
        assert!(text.contains("After"), "text: {text:?}");
        assert!(!text.contains("DSML"), "text: {text:?}");
    }

    #[test]
    fn handles_markers_split_between_chunks() {
        let input = concat!(
            "Hi <\u{ff5c}DSML\u{ff5c}tool_calls>",
            "<\u{ff5c}DSML\u{ff5c}invoke name=\"terminal\">",
            "<\u{ff5c}DSML\u{ff5c}parameter name=\"command\" string=\"true\">pwd</\u{ff5c}DSML\u{ff5c}parameter>",
            "</\u{ff5c}DSML\u{ff5c}invoke>",
            "</\u{ff5c}DSML\u{ff5c}tool_calls> done"
        );
        let chunks: Vec<String> = input.chars().map(|ch| ch.to_string()).collect();
        let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
        let (text, calls) = run(&refs, true);
        assert_eq!(text.trim(), "Hi done");
        assert_eq!(
            calls,
            vec![("terminal".to_string(), json!({"command": "pwd"}))]
        );
    }

    #[test]
    fn drops_calls_and_markup_when_tools_are_not_declared() {
        let input = concat!(
            "Summary\n",
            "<\u{ff5c}DSML\u{ff5c}tool_calls>",
            "<\u{ff5c}DSML\u{ff5c}invoke name=\"terminal\">",
            "<\u{ff5c}DSML\u{ff5c}parameter name=\"command\" string=\"true\">pwd</\u{ff5c}DSML\u{ff5c}parameter>",
            "</\u{ff5c}DSML\u{ff5c}invoke>",
            "</\u{ff5c}DSML\u{ff5c}tool_calls>"
        );
        let (text, calls) = run(&[input], false);
        assert_eq!(calls.len(), 0, "calls: {calls:?}");
        assert_eq!(text.trim(), "Summary");
        assert_eq!(strip_dsml_markup(input).trim(), "Summary");
    }

    #[test]
    fn unwraps_nested_arguments_and_keeps_unclosed_prose() {
        let input = concat!(
            "<\u{ff5c}DSML\u{ff5c}invoke name=\"edit_file\">",
            "<\u{ff5c}DSML\u{ff5c}parameter name=\"arguments\" string=\"false\">{\"path\":\"a.rs\"}</\u{ff5c}DSML\u{ff5c}parameter>",
            "</\u{ff5c}DSML\u{ff5c}invoke>"
        );
        let (_, calls) = run(&[input], true);
        assert_eq!(calls[0].1, json!({"path": "a.rs"}));

        let prose = "To call it write <\u{ff5c}DSML\u{ff5c}invoke name=\"terminal\"> and stop.";
        let (text, calls) = run(&[prose], true);
        assert_eq!(calls.len(), 0, "calls: {calls:?}");
        assert!(text.contains("To call it write"), "text: {text:?}");
        assert!(text.contains("and stop."), "text: {text:?}");
        assert!(!text.contains("DSML"), "text: {text:?}");
    }
}
