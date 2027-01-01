//! Display helpers for backend context usage slices.

use rin_core::{UsageKind as CoreUsageKind, UsageView};

use crate::theme;

/// Grouping of context elements for the usage breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// System prompts, skill indexes, MCP listings and request-only tool definitions.
    Knowledge,
    /// User messages, answers, assistant replies and questions.
    Chat,
    /// Thinking elements.
    Thinking,
    /// Injected context notes.
    Hint,
    /// Read, search and other file tool calls and results.
    Read,
    /// Terminal tool calls and results.
    Terminal,
    /// MCP tool calls and results.
    Mcp,
}

impl UsageKind {
    /// Display name of the slice.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Knowledge => "Knowledge",
            Self::Chat => "Chat",
            Self::Thinking => "Think",
            Self::Hint => "Hint",
            Self::Read => "Read",
            Self::Terminal => "Terminal",
            Self::Mcp => "MCP",
        }
    }

    /// Slice color as `0xRRGGBB`.
    #[must_use]
    pub fn color(self) -> u32 {
        match self {
            Self::Knowledge => theme::hue_color(-25.0, 0.25),
            Self::Chat => theme::accent(),
            Self::Thinking => theme::hue_color(20.0, 0.2),
            Self::Hint => theme::hue_color(55.0, 0.5),
            Self::Read => theme::hue_color(150.0, 0.45),
            Self::Terminal => theme::hue_color(190.0, 0.45),
            Self::Mcp => theme::hue_color(290.0, 0.4),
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
    /// Number of context elements in this group.
    pub items: u32,
    /// Whether the exact share is below two percent.
    pub tiny: bool,
}

/// Builds the seven display slices from a backend usage view.
#[must_use]
pub fn display_slices(view: &UsageView) -> [UsageSlice; 7] {
    let mut slices = [UsageSlice {
        kind: UsageKind::Knowledge,
        tokens: 0,
        percent: 0,
        items: 0,
        tiny: true,
    }; 7];
    let kinds = [
        UsageKind::Knowledge,
        UsageKind::Chat,
        UsageKind::Thinking,
        UsageKind::Hint,
        UsageKind::Read,
        UsageKind::Terminal,
        UsageKind::Mcp,
    ];
    for (slot, kind) in slices.iter_mut().zip(kinds) {
        slot.kind = kind;
        if let Some(found) = view
            .slices
            .iter()
            .find(|slice| slice.kind == core_kind(kind))
        {
            slot.tokens = found.tokens;
            slot.percent = found.percent;
            slot.items = found.items;
            slot.tiny = view.window_tokens == 0
                || u128::from(found.tokens) * 100 < u128::from(view.window_tokens) * 2;
        }
    }
    slices
}

const fn core_kind(kind: UsageKind) -> CoreUsageKind {
    match kind {
        UsageKind::Knowledge => CoreUsageKind::Knowledge,
        UsageKind::Chat => CoreUsageKind::Chat,
        UsageKind::Thinking => CoreUsageKind::Thinking,
        UsageKind::Hint => CoreUsageKind::Hint,
        UsageKind::Read => CoreUsageKind::Read,
        UsageKind::Terminal => CoreUsageKind::Terminal,
        UsageKind::Mcp => CoreUsageKind::Mcp,
    }
}

/// Explanation of the request-only additions shown after the context stream.
pub const TAIL_NOTE: &str =
    "Tail additions: workspace context note; tool definitions for the available tools.";
