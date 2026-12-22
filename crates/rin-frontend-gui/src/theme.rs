//! Palette and theme values taken from the interface blueprint.

use std::sync::Arc;

use gpui::{
    App, HighlightStyle, Hsla, Pixels, SharedString, StyleRefinement, Styled as _, px, rems, rgb,
};
use gpui_component::ActiveTheme as _;
use gpui_component::highlighter::HighlightTheme;
use gpui_component::scroll::ScrollbarMode;
use gpui_component::text::TextViewStyle;
use gpui_component::theme::{Theme, ThemeMode};
use rin_core::AnsiColor;

pub const BG_CHROME: u32 = 0x15_171b;
pub const BG_EDITOR: u32 = 0x1a_1d22;
pub const BG_RAISED: u32 = 0x1f_232a;
pub const BG_HOVER: u32 = 0x21_252c;
pub const BG_ACTIVE: u32 = 0x28_2d36;
pub const LINE: u32 = 0x26_2a32;
pub const LINE_STRONG: u32 = 0x34_3a45;
pub const LINE_FOCUS: u32 = 0x3a_4657;
pub const LINE_HOVER: u32 = 0x4a_5568;
pub const FG: u32 = 0xb7_bec8;
pub const FG_STRONG: u32 = 0xe0_e5ec;
pub const FG_DIM: u32 = 0x81_8a96;
pub const FG_FAINT: u32 = 0x5b_636e;
pub const ACCENT: u32 = 0x6e_a0ec;
pub const INLINE_CODE_FG: u32 = 0xc9_d3e0;
pub const CODE_BLOCK_BG: u32 = 0x14_161a;
pub const CODE_BLOCK_FG: u32 = 0xae_b8c6;
pub const AMBER: u32 = 0xd0_a26e;
pub const RED: u32 = 0xd9_7c7c;
pub const GREEN: u32 = 0x78_c48c;
pub const RING_TRACK: u32 = 0x2b_303a;
pub const WINDOW_CLOSE_HOVER: u32 = 0xc4_2b1c;
pub const WINDOW_CLOSE_ACTIVE: u32 = 0xa5_25_1a;
pub const WINDOW_MAC_CLOSE: u32 = 0xff_5f57;
pub const WINDOW_MAC_MINIMIZE: u32 = 0xfe_bc_2e;
pub const WINDOW_MAC_ZOOM: u32 = 0x28_c8_40;

/// Builds a color with an explicit alpha factor.
pub fn tone(hex: u32, alpha: f32) -> Hsla {
    rgb(hex).opacity(alpha).into()
}

/// Colors for the 16 named ANSI terminal colors on the dark document surface.
const ANSI_PALETTE: [u32; 16] = [
    0x3b_40_48, 0xd9_7c_7c, 0x78_c4_8c, 0xd0_a2_6e, 0x6e_a0_ec, 0xb0_86_d6, 0x62_b6_c8, 0xb7_be_c8,
    0x66_6d_78, 0xf0_8c_8c, 0x8f_d8_a2, 0xe6_b8_82, 0x8b_b4_f2, 0xc6_9e_e8, 0x7a_cc_dd, 0xe0_e5_ec,
];

/// Resolves an ANSI color for the document surface, falling back to `default`
/// for unnamed colors.
pub fn ansi_color(color: AnsiColor, default: Hsla) -> Hsla {
    let hex = match color {
        AnsiColor::Named(index) => ANSI_PALETTE.get(usize::from(index)).copied(),
        AnsiColor::Indexed(index) => Some(indexed_color(index)),
        AnsiColor::Rgb(r, g, b) => Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)),
    };
    hex.map_or(default, |hex| rgb(hex).into())
}

fn indexed_color(index: u8) -> u32 {
    if let Some(hex) = ANSI_PALETTE.get(usize::from(index)) {
        return *hex;
    }
    if index < 232 {
        let value = u32::from(index - 16);
        let r = cube_level(value / 36);
        let g = cube_level((value % 36) / 6);
        let b = cube_level(value % 6);
        return (r << 16) | (g << 8) | b;
    }
    let gray = 8 + u32::from(index - 232) * 10;
    (gray << 16) | (gray << 8) | gray
}

const fn cube_level(value: u32) -> u32 {
    if value == 0 { 0 } else { 55 + 40 * value }
}

/// Installs the dark palette and the Noto Sans typography into the component theme.
pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = "Noto Sans".into();
        theme.font_size = px(13.);
        theme.radius = px(4.);
        theme.focus_ring = false;
        // The document scrollbar belongs to the document, not to the platform:
        // it shows while scrolling and fades two seconds after the last scroll
        // on every system, instead of following the hover-reveal convention.
        theme.scrollbar_mode = ScrollbarMode::Scrolling;
        theme.colors.background = rgb(BG_EDITOR).into();
        theme.colors.foreground = rgb(FG).into();
        theme.colors.muted = rgb(BG_RAISED).into();
        theme.colors.muted_foreground = rgb(FG_DIM).into();
        theme.colors.border = rgb(LINE).into();
        theme.colors.input = rgb(BG_EDITOR).into();
        theme.colors.primary = rgb(ACCENT).into();
        theme.colors.primary_foreground = rgb(BG_CHROME).into();
        theme.colors.accent = rgb(BG_RAISED).into();
        theme.colors.caret = rgb(FG_STRONG).into();
        theme.colors.selection = tone(ACCENT, 0.28);
        theme.colors.scrollbar = rgb(BG_EDITOR).into();
        theme.colors.scrollbar_thumb = rgb(LINE_STRONG).into();
        theme.colors.scrollbar_thumb_hover = rgb(LINE_HOVER).into();
    });
}

/// Returns the resolved monospace family for code, tool rows and compact labels.
pub fn mono(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
}

/// Builds the Markdown presentation for context elements at the given zoom.
pub fn markdown_style(zoom: f32) -> TextViewStyle {
    let code_block = StyleRefinement::default()
        .bg(rgb(CODE_BLOCK_BG))
        .border_1()
        .border_color(rgb(LINE))
        .rounded(px(4. * zoom))
        .p(px(8. * zoom))
        .text_size(px(11.5 * zoom))
        .text_color(rgb(CODE_BLOCK_FG));
    let heading_font_size = Arc::new(move |level: u8, _base: Pixels| match level {
        1 => px(14. * zoom),
        2 => px(13.5 * zoom),
        _ => px(13. * zoom),
    });
    TextViewStyle {
        paragraph_gap: rems(0.6 * zoom),
        heading_base_font_size: px(13. * zoom),
        heading_font_size: Some(heading_font_size),
        highlight_theme: HighlightTheme::default_dark(),
        code_block,
        table: StyleRefinement::default(),
        table_head: StyleRefinement::default(),
        table_cell: StyleRefinement::default(),
        inline_code: HighlightStyle {
            color: Some(rgb(INLINE_CODE_FG).into()),
            background_color: Some(rgb(BG_RAISED).into()),
            ..Default::default()
        },
        is_dark: true,
    }
}

/// Refines inline code boxes to the blueprint's bordered chips at the given zoom.
pub fn inline_code_refinement(zoom: f32) -> StyleRefinement {
    StyleRefinement::default()
        .border_1()
        .border_color(rgb(LINE))
        .rounded(px(3. * zoom))
        .px(px(4. * zoom))
}
