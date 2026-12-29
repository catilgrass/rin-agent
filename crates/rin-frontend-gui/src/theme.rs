//! Palette and theme values for the light and dark appearances.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use gpui::{
    App, HighlightStyle, Hsla, Pixels, SharedString, StyleRefinement, Styled as _,
    WindowAppearance, px, rems, rgb,
};
use gpui_component::ActiveTheme as _;
use gpui_component::highlighter::HighlightTheme;
use gpui_component::scroll::ScrollbarMode;
use gpui_component::text::TextViewStyle;
use gpui_component::theme::{Theme, ThemeMode};
use rin_core::{AnsiColor, ThemeColor};

/// Whether the current palette is dark, selected before the first window opens.
static DARK_MODE: AtomicBool = AtomicBool::new(true);

#[derive(Clone, Copy)]
struct Palette {
    bg_chrome: u32,
    bg_editor: u32,
    bg_raised: u32,
    bg_hover: u32,
    bg_active: u32,
    line: u32,
    line_strong: u32,
    line_focus: u32,
    line_hover: u32,
    fg: u32,
    fg_strong: u32,
    fg_dim: u32,
    fg_faint: u32,
    accent: u32,
    inline_code_fg: u32,
    code_block_bg: u32,
    code_block_fg: u32,
    amber: u32,
    red: u32,
    green: u32,
    ring_track: u32,
}

const DARK_PALETTE: Palette = Palette {
    bg_chrome: 0x15_171b,
    bg_editor: 0x1a_1d22,
    bg_raised: 0x1f_232a,
    bg_hover: 0x21_252c,
    bg_active: 0x28_2d36,
    line: 0x26_2a32,
    line_strong: 0x34_3a45,
    line_focus: 0x3a_4657,
    line_hover: 0x4a_5568,
    fg: 0xb7_bec8,
    fg_strong: 0xe0_e5ec,
    fg_dim: 0x81_8a96,
    fg_faint: 0x5b_636e,
    accent: 0x6e_a0ec,
    inline_code_fg: 0xc9_d3e0,
    code_block_bg: 0x14_161a,
    code_block_fg: 0xae_b8c6,
    amber: 0xd0_a26e,
    red: 0xd9_7c7c,
    green: 0x78_c48c,
    ring_track: 0x2b_303a,
};

const LIGHT_PALETTE: Palette = Palette {
    bg_chrome: 0xf4_f5f7,
    bg_editor: 0xff_ffff,
    bg_raised: 0xf7_f8fa,
    bg_hover: 0xeb_edf1,
    bg_active: 0xe1_e4ea,
    line: 0xe3_e6eb,
    line_strong: 0xc9_ced7,
    line_focus: 0x7d_a6dc,
    line_hover: 0xa9_b2bf,
    fg: 0x4a_5261,
    fg_strong: 0x1f_2329,
    fg_dim: 0x6b_7280,
    fg_faint: 0x98_a0ac,
    accent: 0x3f_72c4,
    inline_code_fg: 0x2f_3a4a,
    code_block_bg: 0xf3_f5f8,
    code_block_fg: 0x32_3d4c,
    amber: 0xa8_6a24,
    red: 0xc6_4b4b,
    green: 0x3e_8b59,
    ring_track: 0xd9_dde4,
};

pub const WINDOW_CLOSE_HOVER: u32 = 0xc4_2b1c;
pub const WINDOW_CLOSE_ACTIVE: u32 = 0xa5_25_1a;
pub const WINDOW_MAC_CLOSE: u32 = 0xff_5f57;
pub const WINDOW_MAC_MINIMIZE: u32 = 0xfe_bc_2e;
pub const WINDOW_MAC_ZOOM: u32 = 0x28_c8_40;

/// Resolved appearance options passed to the theme installer.
#[derive(Debug, Clone, Copy)]
pub struct ThemeOptions {
    /// Selected accent color choice.
    pub color: ThemeColor,
    /// Custom light theme background color as `0xRRGGBB`.
    pub custom_light_bg: u32,
    /// Custom dark theme background color as `0xRRGGBB`.
    pub custom_dark_bg: u32,
    /// Custom primary color as `0xRRGGBB`.
    pub custom_primary: u32,
    /// Accent sampled from the active background image, when any.
    pub background_accent: Option<u32>,
}

static PALETTE: RwLock<Palette> = RwLock::new(DARK_PALETTE);

/// Returns whether the current palette is dark.
fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

fn palette() -> Palette {
    *PALETTE.read().unwrap_or_else(PoisonError::into_inner)
}

fn channel(color: u32, shift: u32) -> u8 {
    u8::try_from((color >> shift) & 0xff).unwrap_or(0)
}

fn shift_color(color: u32, base_bg: u32, bg: u32) -> u32 {
    let shift = |offset: u32| -> u32 {
        let current = i32::from(channel(color, offset));
        let base = i32::from(channel(base_bg, offset));
        let target = i32::from(channel(bg, offset));
        let value = (current - base + target).clamp(0, 255);
        u32::from(u8::try_from(value).unwrap_or(0))
    };
    (shift(16) << 16) | (shift(8) << 8) | shift(0)
}

fn remap_background(base: &Palette, bg: u32) -> Palette {
    let shift = |color: u32| shift_color(color, base.bg_editor, bg);
    Palette {
        bg_chrome: shift(base.bg_chrome),
        bg_editor: bg,
        bg_raised: shift(base.bg_raised),
        bg_hover: shift(base.bg_hover),
        bg_active: shift(base.bg_active),
        line: shift(base.line),
        line_strong: shift(base.line_strong),
        line_focus: shift(base.line_focus),
        line_hover: shift(base.line_hover),
        code_block_bg: shift(base.code_block_bg),
        ring_track: shift(base.ring_track),
        ..*base
    }
}

const fn preset_color(
    color: ThemeColor,
    dark: bool,
    background_accent: Option<u32>,
    custom_primary: u32,
) -> Option<u32> {
    match color {
        ThemeColor::Cyan => Some(if dark { 0x6e_a0ec } else { 0x3f_72c4 }),
        ThemeColor::Blue => Some(if dark { 0x5b_8ff0 } else { 0x2a_5fd0 }),
        ThemeColor::Yellow => Some(if dark { 0xd6_b15e } else { 0xa8_7a1f }),
        ThemeColor::Red => Some(if dark { 0xd9_7c7c } else { 0xc6_4b4b }),
        ThemeColor::Purple => Some(if dark { 0xb0_86d6 } else { 0x7b_55b5 }),
        ThemeColor::BackgroundImage => background_accent,
        ThemeColor::Custom => Some(custom_primary),
    }
}

/// Returns the accent color displayed for one theme color option.
#[must_use]
pub fn option_color(
    color: ThemeColor,
    dark: bool,
    background_accent: Option<u32>,
    custom_primary: u32,
) -> u32 {
    let base = if dark {
        DARK_PALETTE.accent
    } else {
        LIGHT_PALETTE.accent
    };
    preset_color(color, dark, background_accent, custom_primary).unwrap_or(base)
}

fn boost_saturation(color: u32) -> u32 {
    let r = i32::from(channel(color, 16));
    let g = i32::from(channel(color, 8));
    let b = i32::from(channel(color, 0));
    let gray = (r * 77 + g * 150 + b * 29) / 256;
    let boost = |channel: i32| -> u32 {
        let value = (gray + (channel - gray) * 2).clamp(0, 255);
        u32::from(u8::try_from(value).unwrap_or(0))
    };
    (boost(r) << 16) | (boost(g) << 8) | boost(b)
}

/// Samples an accent color from the supplied background image.
#[must_use]
pub fn image_accent(path: &Path) -> Option<u32> {
    let image = image::open(path).ok()?.to_rgb8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let total = u64::from(width) * u64::from(height);
    let step = (total / 4096).max(1);
    let mut red = 0_u64;
    let mut green = 0_u64;
    let mut blue = 0_u64;
    let mut count = 0_u64;
    for (index, pixel) in image.pixels().enumerate() {
        if !(index as u64).is_multiple_of(step) {
            continue;
        }
        red += u64::from(pixel[0]);
        green += u64::from(pixel[1]);
        blue += u64::from(pixel[2]);
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let red = u32::try_from(red / count).unwrap_or(0);
    let green = u32::try_from(green / count).unwrap_or(0);
    let blue = u32::try_from(blue / count).unwrap_or(0);
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    if max - min < 12 {
        return None;
    }
    Some(boost_saturation((red << 16) | (green << 8) | blue))
}

pub fn bg_chrome() -> u32 {
    palette().bg_chrome
}

pub fn bg_editor() -> u32 {
    palette().bg_editor
}

pub fn bg_raised() -> u32 {
    palette().bg_raised
}

pub fn bg_hover() -> u32 {
    palette().bg_hover
}

pub fn bg_active() -> u32 {
    palette().bg_active
}

pub fn line() -> u32 {
    palette().line
}

pub fn line_strong() -> u32 {
    palette().line_strong
}

pub fn line_focus() -> u32 {
    palette().line_focus
}

pub fn line_hover() -> u32 {
    palette().line_hover
}

pub fn fg() -> u32 {
    palette().fg
}

pub fn fg_strong() -> u32 {
    palette().fg_strong
}

pub fn fg_dim() -> u32 {
    palette().fg_dim
}

pub fn fg_faint() -> u32 {
    palette().fg_faint
}

pub fn accent() -> u32 {
    palette().accent
}

pub fn inline_code_fg() -> u32 {
    palette().inline_code_fg
}

pub fn code_block_bg() -> u32 {
    palette().code_block_bg
}

pub fn code_block_fg() -> u32 {
    palette().code_block_fg
}

pub fn amber() -> u32 {
    palette().amber
}

pub fn red() -> u32 {
    palette().red
}

pub fn green() -> u32 {
    palette().green
}

pub fn ring_track() -> u32 {
    palette().ring_track
}

/// Subtle row hover overlay that stays visible on either document surface.
pub fn row_hover() -> Hsla {
    if is_dark() {
        tone(0xff_ffff, 0.018)
    } else {
        tone(0x00_0000, 0.03)
    }
}

/// Builds a color with an explicit alpha factor.
pub fn tone(hex: u32, alpha: f32) -> Hsla {
    rgb(hex).opacity(alpha).into()
}

/// Colors for the 16 named ANSI terminal colors on each document surface.
const ANSI_DARK: [u32; 16] = [
    0x3b_40_48, 0xd9_7c_7c, 0x78_c4_8c, 0xd0_a2_6e, 0x6e_a0_ec, 0xb0_86_d6, 0x62_b6_c8, 0xb7_bec8,
    0x66_6d_78, 0xf0_8c_8c, 0x8f_d8_a2, 0xe6_b8_82, 0x8b_b4_f2, 0xc6_9e_e8, 0x7a_cc_dd, 0xe0_e5ec,
];

const ANSI_LIGHT: [u32; 16] = [
    0x2f_3540, 0xbd_3a3a, 0x2f_7d4a, 0x9a_6a1f, 0x2f_6fbb, 0x8a_4fb0, 0x1f_7f8f, 0x8a_94a3,
    0x6b_7280, 0xd9_4f4a, 0x3f_a564, 0xb8_860b, 0x4a_86d6, 0xa5_6bc4, 0x2f_a3b5, 0x11_1827,
];

fn ansi_palette() -> &'static [u32; 16] {
    if is_dark() { &ANSI_DARK } else { &ANSI_LIGHT }
}

/// Resolves an ANSI color for the document surface, falling back to `default`
/// for unnamed colors.
pub fn ansi_color(color: AnsiColor, default: Hsla) -> Hsla {
    let hex = match color {
        AnsiColor::Named(index) => ansi_palette().get(usize::from(index)).copied(),
        AnsiColor::Indexed(index) => Some(indexed_color(index)),
        AnsiColor::Rgb(r, g, b) => Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)),
    };
    hex.map_or(default, |hex| rgb(hex).into())
}

fn indexed_color(index: u8) -> u32 {
    if let Some(hex) = ansi_palette().get(usize::from(index)) {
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

/// Returns whether a platform appearance resolves to the dark palette.
pub const fn appearance_is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// Installs the selected palette and Noto Sans typography into the component theme.
pub fn apply(cx: &mut App, dark: bool, options: &ThemeOptions) {
    DARK_MODE.store(dark, Ordering::Relaxed);
    let base = if dark { &DARK_PALETTE } else { &LIGHT_PALETTE };
    let mut palette = *base;
    if options.color == ThemeColor::Custom {
        let bg = if dark {
            options.custom_dark_bg
        } else {
            options.custom_light_bg
        };
        palette = remap_background(base, bg);
        palette.accent = options.custom_primary;
    } else if let Some(accent) = preset_color(
        options.color,
        dark,
        options.background_accent,
        options.custom_primary,
    ) {
        palette.accent = accent;
    }
    {
        let mut guard = PALETTE.write().unwrap_or_else(PoisonError::into_inner);
        *guard = palette;
    }
    Theme::change(
        if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    Theme::update(cx, |theme| {
        theme.font_family = "Noto Sans".into();
        theme.font_size = px(13.);
        theme.radius = px(4.);
        theme.focus_ring = false;
        // The document scrollbar belongs to the document, not to the platform:
        // it shows while scrolling and fades two seconds after the last scroll
        // on every system, instead of following the hover-reveal convention.
        theme.scrollbar_mode = ScrollbarMode::Scrolling;
        theme.colors.background = rgb(bg_editor()).into();
        theme.colors.foreground = rgb(fg()).into();
        theme.colors.muted = rgb(bg_raised()).into();
        theme.colors.muted_foreground = rgb(fg_dim()).into();
        theme.colors.border = rgb(line()).into();
        theme.colors.input = rgb(bg_editor()).into();
        theme.colors.primary = rgb(accent()).into();
        theme.colors.primary_foreground = rgb(bg_chrome()).into();
        theme.colors.accent = rgb(bg_raised()).into();
        theme.colors.caret = rgb(fg_strong()).into();
        theme.colors.selection = tone(accent(), 0.28);
        theme.colors.scrollbar = rgb(bg_editor()).into();
        theme.colors.scrollbar_thumb = rgb(line_strong()).into();
        theme.colors.scrollbar_thumb_hover = rgb(line_hover()).into();
    });
}

/// Returns the resolved monospace family for code, tool rows and compact labels.
pub fn mono(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
}

/// Builds the Markdown presentation for context elements at the given zoom.
pub fn markdown_style(zoom: f32) -> TextViewStyle {
    let dark = is_dark();
    let code_block = StyleRefinement::default()
        .bg(rgb(code_block_bg()))
        .border_1()
        .border_color(rgb(line()))
        .rounded(px(4. * zoom))
        .p(px(8. * zoom))
        .text_size(px(11.5 * zoom))
        .text_color(rgb(code_block_fg()));
    let heading_font_size = Arc::new(move |level: u8, _base: Pixels| match level {
        1 => px(14. * zoom),
        2 => px(13.5 * zoom),
        _ => px(13. * zoom),
    });
    TextViewStyle {
        paragraph_gap: rems(0.6 * zoom),
        heading_base_font_size: px(13. * zoom),
        heading_font_size: Some(heading_font_size),
        highlight_theme: if dark {
            HighlightTheme::default_dark()
        } else {
            HighlightTheme::default_light()
        },
        code_block,
        table: StyleRefinement::default(),
        table_head: StyleRefinement::default(),
        table_cell: StyleRefinement::default(),
        inline_code: HighlightStyle {
            color: Some(rgb(inline_code_fg()).into()),
            background_color: Some(tone(0x00_0000, if dark { 0.18 } else { 0.07 })),
            ..Default::default()
        },
        is_dark: dark,
    }
}

/// Refines inline code boxes to the blueprint's bordered chips at the given zoom.
pub fn inline_code_refinement(zoom: f32) -> StyleRefinement {
    StyleRefinement::default()
        .border_1()
        .border_color(rgb(line()))
        .rounded(px(3. * zoom))
        .px(px(4. * zoom))
}
