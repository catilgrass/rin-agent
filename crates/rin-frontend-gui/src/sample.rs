//! Demo values shown until usage, settings and memory are wired to live data.

/// One slice of the context usage breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// System prompt.
    System,
    /// Skill index.
    Skills,
    /// User elements.
    User,
    /// Assistant elements.
    Assistant,
    /// Thinking elements.
    Thinking,
    /// Tool calls and results.
    Tools,
}

/// One usage slice shown in the usage popover.
#[derive(Debug, Clone, Copy)]
pub struct UsageSlice {
    pub kind: UsageKind,
    pub name: &'static str,
    pub percent: u8,
    pub color: u32,
}

/// Context usage breakdown shown in the top bar and its popover.
pub const USAGE: [UsageSlice; 6] = [
    UsageSlice {
        kind: UsageKind::System,
        name: "System",
        percent: 8,
        color: 0x7f_8ea3,
    },
    UsageSlice {
        kind: UsageKind::Skills,
        name: "Skills",
        percent: 3,
        color: 0xb4_8ead,
    },
    UsageSlice {
        kind: UsageKind::User,
        name: "User",
        percent: 17,
        color: 0x85_c08b,
    },
    UsageSlice {
        kind: UsageKind::Assistant,
        name: "Assistant",
        percent: 15,
        color: 0x6e_a0ec,
    },
    UsageSlice {
        kind: UsageKind::Thinking,
        name: "Thinking",
        percent: 4,
        color: 0x8d_99ab,
    },
    UsageSlice {
        kind: UsageKind::Tools,
        name: "Tools",
        percent: 9,
        color: 0xd0_a26e,
    },
];

/// Percent of the context window currently in use.
pub fn usage_total() -> u8 {
    USAGE.iter().map(|slice| slice.percent).sum()
}

/// Indexed file count shown beside the project chip.
pub const INDEX_COUNT: &str = "128";

/// Request-only memory note shown after the context stream.
pub const MEMORY: &str = "Related memory: `span_end` failures usually come from CRLF line endings that are not counted in the length.";

/// Explanation of the request-only additions shown after the context stream.
pub const TAIL_NOTE: &str = "Tail additions: tool definitions (read, edit, search, terminal, question); reply format rules; 1 related memory.";

/// Model shown in the settings sheet.
pub const MODEL: &str = "deepseek-flash";
/// Shell shown in the settings sheet.
pub const SHELL: &str = "pwsh";
/// Image encoding shown in the settings sheet.
pub const IMAGE_OUTPUT: &str = "base64";
/// Masked API key shown in the settings sheet.
pub const API_KEY: &str = "********";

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
