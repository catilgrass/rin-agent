//! Context usage estimation for the top bar ring and its popover.

use rin_core::{ElementKind, Session};

/// Token budget assumed for one context window.
pub const CONTEXT_WINDOW_TOKENS: u64 = 128_000;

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

/// Estimates tokens from text: four ASCII bytes or one non-ASCII character per token.
#[must_use]
pub fn estimate_tokens(text: &str) -> u64 {
    let ascii = u64::try_from(text.bytes().filter(u8::is_ascii).count()).unwrap_or(u64::MAX);
    let other = u64::try_from(text.chars().filter(|ch| !ch.is_ascii()).count()).unwrap_or(u64::MAX);
    ascii.saturating_add(3) / 4 + other
}

/// Computes the usage breakdown of one session.
#[must_use]
pub fn usage_slices(session: &Session) -> [UsageSlice; 6] {
    let mut tokens = [0_u64; 6];
    for element in &session.elements {
        let index = match element.kind {
            ElementKind::System | ElementKind::Mcp => 0,
            ElementKind::Skills => 1,
            ElementKind::User | ElementKind::Answer => 2,
            ElementKind::Assistant | ElementKind::Question => 3,
            ElementKind::Thinking => 4,
            ElementKind::ToolCall | ElementKind::ToolResult => 5,
        };
        tokens[index] = tokens[index].saturating_add(estimate_tokens(&element.body));
    }
    UsageKind::ALL.map(|kind| {
        let index = match kind {
            UsageKind::System => 0,
            UsageKind::Skills => 1,
            UsageKind::User => 2,
            UsageKind::Assistant => 3,
            UsageKind::Thinking => 4,
            UsageKind::Tools => 5,
        };
        let count = tokens[index];
        let percent = count
            .saturating_mul(100)
            .saturating_add(CONTEXT_WINDOW_TOKENS / 2)
            / CONTEXT_WINDOW_TOKENS;
        UsageSlice {
            kind,
            tokens: count,
            percent: u8::try_from(percent.min(100)).unwrap_or(100),
        }
    })
}

/// Total estimated context usage in percent, capped at 100.
#[must_use]
pub fn usage_percent(slices: &[UsageSlice]) -> u8 {
    let total: u32 = slices.iter().map(|slice| u32::from(slice.percent)).sum();
    u8::try_from(total.min(100)).unwrap_or(100)
}

/// Request-only memory note shown after the context stream.
pub const MEMORY: &str = "Related memory: `span_end` failures usually come from CRLF line endings that are not counted in the length.";

/// Explanation of the request-only additions shown after the context stream.
pub const TAIL_NOTE: &str = "Tail additions: tool definitions (read, edit, search, terminal, question); reply format rules; 1 related memory.";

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
