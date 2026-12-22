//! Context usage estimation for the top bar ring and its popover.

use rin_core::{Element, ElementKind, Session};

/// Grouping of context elements for the usage breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// System prompts and MCP tool listings.
    System,
    /// Skill index.
    Skills,
    /// User messages and answers.
    User,
    /// Assistant replies and questions.
    Assistant,
    /// Thinking elements.
    Thinking,
    /// Tool calls and results.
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

/// Incrementally maintained token estimate for the session elements.
#[derive(Debug, Default)]
pub struct UsageCache {
    entries: Vec<UsageEntry>,
}

#[derive(Debug, Clone, Copy)]
struct UsageEntry {
    kind: UsageKind,
    ascii: u64,
    other: u64,
}

impl UsageCache {
    /// Builds a cache for the current session elements.
    #[must_use]
    pub fn new(session: &Session) -> Self {
        let entries = session.elements.iter().map(entry_for).collect();
        Self { entries }
    }

    /// Rebuilds the cache from a session.
    pub fn reset(&mut self, session: &Session) {
        self.entries.clear();
        self.entries.extend(session.elements.iter().map(entry_for));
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
        let (ascii, other) = count_text(text);
        entry.ascii = entry.ascii.saturating_add(ascii);
        entry.other = entry.other.saturating_add(other);
    }

    /// Computes the usage breakdown from the cached counts for a context window.
    #[must_use]
    pub fn slices(&self, window_tokens: u64) -> [UsageSlice; 6] {
        let mut tokens = [0_u64; 6];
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
    let (ascii, other) = count_text(&element.body);
    UsageEntry {
        kind: kind_for(element.kind),
        ascii,
        other,
    }
}

const fn kind_for(kind: ElementKind) -> UsageKind {
    match kind {
        ElementKind::System | ElementKind::Mcp => UsageKind::System,
        ElementKind::Skills => UsageKind::Skills,
        ElementKind::User | ElementKind::Answer => UsageKind::User,
        ElementKind::Assistant | ElementKind::Question => UsageKind::Assistant,
        ElementKind::Thinking => UsageKind::Thinking,
        ElementKind::ToolCall | ElementKind::ToolResult => UsageKind::Tools,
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
pub const TAIL_NOTE: &str = "Tail additions: tool definitions (read, edit, search, terminal, question); reply format rules.";

/// A demo image attachment pinned after one element body.
pub struct ImageNote {
    pub element: usize,
    pub name: &'static str,
    pub dims: &'static str,
}

/// The image attachment rendered after the first user element.
pub const IMAGE: ImageNote = ImageNote {
    element: 2,
    name: "span-panic.png",
    dims: "1440×900",
};

#[cfg(test)]
mod tests {
    use super::{UsageCache, UsageKind, UsageSlice, usage_percent};
    use rin_core::{Element, ElementKind, Session};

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
}
