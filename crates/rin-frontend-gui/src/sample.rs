//! Context usage estimation for the top bar ring and its popover.

use rin_core::{
    Element, ElementKind, McpBinding, Permission, Session, attachment_note,
    canonical_tool_arguments, tooling, truncate_tool_result, visible_assistant_text,
};

/// Flat token estimate for one image attachment until provider-specific tile
/// counts are available.
const IMAGE_TOKEN_ESTIMATE: u64 = 1_000;

/// Grouping of context elements for the usage breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// System prompts and the request-only workspace note.
    System,
    /// Skill index.
    Skills,
    /// User messages and answers.
    User,
    /// Assistant replies and questions.
    Assistant,
    /// Thinking elements.
    Thinking,
    /// Tool calls, results, MCP listings and request-only tool definitions.
    Tools,
}

impl UsageKind {
    const ALL: [Self; 6] = [
        Self::System,
        Self::Skills,
        Self::User,
        Self::Assistant,
        Self::Thinking,
        Self::Tools,
    ];

    /// Display name of the slice.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Skills => "Skills",
            Self::User => "User",
            Self::Assistant => "Assistant",
            Self::Thinking => "Thinking",
            Self::Tools => "Tools",
        }
    }

    /// Slice color as `0xRRGGBB`.
    #[must_use]
    pub const fn color(self) -> u32 {
        match self {
            Self::System => 0x7f_8ea3,
            Self::Skills => 0xb4_8ead,
            Self::User => 0x85_c08b,
            Self::Assistant => 0x6e_a0ec,
            Self::Thinking => 0x8d_99ab,
            Self::Tools => 0xd0_a26e,
        }
    }
}

/// One computed usage slice shown in the usage popover.
#[derive(Debug, Clone, Copy)]
pub struct UsageSlice {
    /// Slice grouping.
    pub kind: UsageKind,
    /// Estimated tokens in this group.
    pub tokens: u64,
    /// Share of the context window, rounded and capped at 100.
    pub percent: u8,
}

/// Token estimates for request-only additions outside the session elements.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageTail {
    /// Workspace context note tokens.
    pub system: u64,
    /// Tool definition tokens.
    pub tools: u64,
}

/// Estimates request-only token additions for a session.
#[must_use]
pub fn tail_usage(permission: Permission, projects: &[String], mcp: &[McpBinding]) -> UsageTail {
    let system = tooling::workspace_note(projects).map_or(0, |note| text_tokens(&note));
    let specs = tooling::definitions(permission, mcp);
    let mut ascii = 0_u64;
    let mut other = 0_u64;
    for spec in &specs {
        add_counts(&mut ascii, &mut other, &spec.name);
        add_counts(&mut ascii, &mut other, &spec.description);
        add_counts(&mut ascii, &mut other, &spec.parameters.to_string());
        // Wire wrappers around each tool definition add a small fixed amount.
        ascii = ascii.saturating_add(24);
    }
    UsageTail {
        system,
        tools: tokens_from_counts(ascii, other),
    }
}

/// Incrementally maintained token estimate for the session elements.
#[derive(Debug, Default)]
pub struct UsageCache {
    entries: Vec<UsageEntry>,
    tail: UsageTail,
}

#[derive(Debug, Clone, Copy)]
struct UsageEntry {
    kind: UsageKind,
    ascii: u64,
    other: u64,
    assistant: bool,
    hidden: bool,
}

impl UsageCache {
    /// Builds a cache for the current session elements.
    #[must_use]
    pub fn new(session: &Session) -> Self {
        let entries = session.elements.iter().map(entry_for).collect();
        Self {
            entries,
            tail: UsageTail::default(),
        }
    }

    /// Rebuilds the cache from a session.
    pub fn reset(&mut self, session: &Session) {
        self.entries.clear();
        self.entries.extend(session.elements.iter().map(entry_for));
    }

    /// Replaces the request-only token additions.
    pub const fn set_tail(&mut self, tail: UsageTail) {
        self.tail = tail;
    }

    /// Inserts a new element at an index.
    pub fn insert(&mut self, index: usize, element: &Element) {
        let index = index.min(self.entries.len());
        self.entries.insert(index, entry_for(element));
    }

    /// Removes the element at an index.
    pub fn remove(&mut self, index: usize) {
        if index < self.entries.len() {
            self.entries.remove(index);
        }
    }

    /// Replaces the token count for one element body.
    pub fn replace(&mut self, index: usize, element: &Element) {
        if let Some(entry) = self.entries.get_mut(index) {
            *entry = entry_for(element);
        }
    }

    /// Adds the counts of text appended to one element.
    pub fn append(&mut self, index: usize, text: &str) {
        let Some(entry) = self.entries.get_mut(index) else {
            return;
        };
        if entry.hidden {
            return;
        }
        let text = if entry.assistant {
            if let Some((visible, _)) = text.split_once(";;") {
                entry.hidden = true;
                visible
            } else {
                text
            }
        } else {
            text
        };
        let (ascii, other) = count_text(text);
        entry.ascii = entry.ascii.saturating_add(ascii);
        entry.other = entry.other.saturating_add(other);
    }

    /// Computes the usage breakdown from the cached counts for a context window.
    #[must_use]
    pub fn slices(&self, window_tokens: u64) -> [UsageSlice; 6] {
        let mut tokens = [0_u64; 6];
        tokens[usage_index(UsageKind::System)] = self.tail.system;
        tokens[usage_index(UsageKind::Tools)] = self.tail.tools;
        for entry in &self.entries {
            let index = usage_index(entry.kind);
            tokens[index] =
                tokens[index].saturating_add(tokens_from_counts(entry.ascii, entry.other));
        }
        UsageKind::ALL.map(|kind| {
            let count = tokens[usage_index(kind)];
            UsageSlice {
                kind,
                tokens: count,
                percent: window_percent(count, window_tokens),
            }
        })
    }
}

fn entry_for(element: &Element) -> UsageEntry {
    let assistant = element.kind == ElementKind::Assistant;
    let hidden = assistant && element.body.contains(";;");
    let text = match element.kind {
        ElementKind::Assistant => visible_assistant_text(&element.body).to_string(),
        ElementKind::ToolCall => tool_call_text(&element.body),
        ElementKind::ToolResult => truncate_tool_result(element.body.trim()),
        _ => element.body.trim().to_string(),
    };
    let (mut ascii, mut other) = count_text(&text);
    if !element.attachments.is_empty() {
        add_counts(
            &mut ascii,
            &mut other,
            &attachment_note(&element.attachments),
        );
        let images = element
            .attachments
            .iter()
            .filter(|attachment| attachment.is_image())
            .count();
        other = other.saturating_add(
            u64::try_from(images)
                .unwrap_or(u64::MAX)
                .saturating_mul(IMAGE_TOKEN_ESTIMATE),
        );
    }
    UsageEntry {
        kind: kind_for(element.kind),
        ascii,
        other,
        assistant,
        hidden,
    }
}

fn tool_call_text(body: &str) -> String {
    let (summary, arguments) = body.split_once('\n').unwrap_or((body, ""));
    let name = summary.split_whitespace().next().unwrap_or_default();
    let arguments = canonical_tool_arguments(arguments);
    if arguments.is_empty() {
        name.to_string()
    } else {
        format!("{name}\n{arguments}")
    }
}

const fn kind_for(kind: ElementKind) -> UsageKind {
    match kind {
        ElementKind::System => UsageKind::System,
        ElementKind::Skills => UsageKind::Skills,
        ElementKind::User | ElementKind::Answer => UsageKind::User,
        ElementKind::Assistant | ElementKind::Question => UsageKind::Assistant,
        ElementKind::Thinking => UsageKind::Thinking,
        ElementKind::Mcp | ElementKind::ToolCall | ElementKind::ToolResult => UsageKind::Tools,
    }
}

const fn usage_index(kind: UsageKind) -> usize {
    match kind {
        UsageKind::System => 0,
        UsageKind::Skills => 1,
        UsageKind::User => 2,
        UsageKind::Assistant => 3,
        UsageKind::Thinking => 4,
        UsageKind::Tools => 5,
    }
}

fn count_text(text: &str) -> (u64, u64) {
    let ascii = u64::try_from(text.bytes().filter(u8::is_ascii).count()).unwrap_or(u64::MAX);
    let other = u64::try_from(text.chars().filter(|ch| !ch.is_ascii()).count()).unwrap_or(u64::MAX);
    (ascii, other)
}

fn add_counts(ascii: &mut u64, other: &mut u64, text: &str) {
    let (text_ascii, text_other) = count_text(text);
    *ascii = (*ascii).saturating_add(text_ascii);
    *other = (*other).saturating_add(text_other);
}

fn text_tokens(text: &str) -> u64 {
    let (ascii, other) = count_text(text);
    tokens_from_counts(ascii, other)
}

const fn tokens_from_counts(ascii: u64, other: u64) -> u64 {
    (ascii.saturating_add(3) / 4).saturating_add(other)
}

/// Total estimated context usage in percent, capped at 100.
#[must_use]
pub fn usage_percent(slices: &[UsageSlice], window_tokens: u64) -> u8 {
    let total = slices
        .iter()
        .map(|slice| slice.tokens)
        .fold(0_u64, u64::saturating_add);
    window_percent(total, window_tokens)
}

fn window_percent(tokens: u64, window_tokens: u64) -> u8 {
    let window_tokens = window_tokens.max(1);
    let percent = tokens.saturating_mul(100).saturating_add(window_tokens / 2) / window_tokens;
    u8::try_from(percent.min(100)).unwrap_or(100)
}

/// Explanation of the request-only additions shown after the context stream.
pub const TAIL_NOTE: &str =
    "Tail additions: workspace context note; tool definitions for the available tools.";

#[cfg(test)]
mod tests {
    use super::{
        UsageCache, UsageKind, UsageSlice, UsageTail, tail_usage, usage_index, usage_percent,
    };
    use rin_core::{Element, ElementKind, Permission, Session};

    #[test]
    fn computes_usage_percent_from_total_tokens() {
        let slices = [
            UsageSlice {
                kind: UsageKind::System,
                tokens: 300_000,
                percent: 30,
            },
            UsageSlice {
                kind: UsageKind::Tools,
                tokens: 320_000,
                percent: 32,
            },
        ];
        assert_eq!(usage_percent(&slices, 1_000_000), 62);
        assert_eq!(usage_percent(&slices, 1_048_576), 59);
        let tiny = [UsageSlice {
            kind: UsageKind::User,
            tokens: 5_000,
            percent: 1,
        }];
        assert_eq!(usage_percent(&tiny, 1_000_000), 1);
        assert_eq!(usage_percent(&tiny, 0), 100);
    }

    #[test]
    fn cache_tracks_structural_and_body_changes() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "hello");
        let mut cache = UsageCache::new(&session);
        assert_eq!(cache.slices(1_000_000)[2].tokens, 2);

        session.elements[0].body.push_str(" world");
        cache.append(0, " world");
        assert_eq!(cache.slices(1_000_000)[2].tokens, 3);

        let tool = Element::new(ElementKind::ToolResult, Some(1), "12345678");
        session.elements.push(tool.clone());
        cache.insert(1, &tool);
        assert_eq!(cache.slices(1_000_000)[5].tokens, 2);

        let replaced = Element::new(ElementKind::ToolResult, Some(1), "1234");
        session.elements[1] = replaced.clone();
        cache.replace(1, &replaced);
        assert_eq!(cache.slices(1_000_000)[5].tokens, 1);

        cache.remove(1);
        session.elements.remove(1);
        assert_eq!(cache.slices(1_000_000)[5].tokens, 0);

        let mut rebuilt = UsageCache::new(&session);
        assert_eq!(
            rebuilt.slices(1_000_000).map(|slice| slice.tokens),
            cache.slices(1_000_000).map(|slice| slice.tokens)
        );
        rebuilt.reset(&session);
        assert_eq!(
            rebuilt.slices(1_000_000).map(|slice| slice.tokens),
            cache.slices(1_000_000).map(|slice| slice.tokens)
        );
    }

    #[test]
    fn excludes_hidden_reply_tails_and_classifies_mcp_as_tools() {
        let mut session = Session::default();
        session.push(ElementKind::Mcp, None, "12345678");
        session.push(
            ElementKind::Assistant,
            Some(1),
            "visible;;hidden hidden hidden",
        );
        session.push(
            ElementKind::ToolCall,
            Some(1),
            "read_file path\n{\"path\":\"a\"}",
        );
        let slices = UsageCache::new(&session).slices(1_000_000);
        assert_eq!(slices[3].tokens, 2);
        assert_eq!(slices[0].tokens, 0);
        assert!(slices[5].tokens > 2);
    }

    #[test]
    fn ignores_appended_text_after_a_reply_breakpoint() {
        let mut session = Session::default();
        session.push(ElementKind::Assistant, Some(1), "before");
        let mut cache = UsageCache::new(&session);
        cache.append(0, " after;;tail");
        assert_eq!(cache.slices(1_000_000)[3].tokens, 3);
        cache.append(0, " more hidden");
        assert_eq!(cache.slices(1_000_000)[3].tokens, 3);
    }

    #[test]
    fn counts_attachment_paths_and_images_in_usage() {
        use rin_core::{Attachment, AttachmentKind};

        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "hi");
        let plain = UsageCache::new(&session).slices(1_000_000)[2].tokens;
        session.elements[0].attachments = vec![
            Attachment {
                kind: AttachmentKind::Image,
                name: "shot.png".to_string(),
                path: "/cas/ab/hash.png".to_string(),
                media_type: Some("image/png".to_string()),
            },
            Attachment {
                kind: AttachmentKind::File,
                name: "notes.txt".to_string(),
                path: "/cas/cd/hash.txt".to_string(),
                media_type: None,
            },
        ];
        let with_attachments = UsageCache::new(&session).slices(1_000_000)[2].tokens;
        assert!(plain >= 1);
        assert!(with_attachments >= plain + 1_000);
    }

    #[test]
    fn includes_request_only_tail_tokens_in_usage_slices() {
        let mut cache = UsageCache::new(&Session::default());
        cache.set_tail(UsageTail {
            system: 11,
            tools: 23,
        });
        let slices = cache.slices(1_000_000);
        assert_eq!(slices[usage_index(UsageKind::System)].tokens, 11);
        assert_eq!(slices[usage_index(UsageKind::Tools)].tokens, 23);
        assert_eq!(usage_percent(&slices, 100), 34);

        let chat = tail_usage(Permission::Chat, &[], &[]);
        let terminal = tail_usage(Permission::AskTerminal, &[], &[]);
        assert!(chat.tools > 0);
        assert!(terminal.tools > chat.tools);
        let project = tail_usage(Permission::Chat, &["D:\\rin".to_string()], &[]);
        assert!(project.system > 0);
    }
}
