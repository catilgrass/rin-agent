//! Palette and theme values for the light and dark appearances.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use image::{DynamicImage, GenericImageView as _};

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
    /// Accent colors sampled from the active background image, when any.
    pub background_accent: Option<BackgroundAccent>,
}

/// Light and dark accent colors sampled from a background image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackgroundAccent {
    /// Accent used by the light theme.
    pub day: u32,
    /// Accent used by the dark theme.
    pub night: u32,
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
        code_block_bg: shift(base.code_block_bg),
        ring_track: shift(base.ring_track),
        ..*base
    }
}

fn preset_color(
    color: ThemeColor,
    dark: bool,
    background_accent: Option<BackgroundAccent>,
    custom_primary: u32,
) -> Option<u32> {
    match color {
        ThemeColor::Blue => Some(if dark { 0x5b_8ff0 } else { 0x2a_5fd0 }),
        ThemeColor::Green => Some(if dark { 0x6a_cf8a } else { 0x2f_8f5a }),
        ThemeColor::Yellow => Some(if dark { 0xd6_b15e } else { 0xa8_7a1f }),
        ThemeColor::Red => Some(if dark { 0xd9_7c7c } else { 0xc6_4b4b }),
        ThemeColor::Purple => Some(if dark { 0xb0_86d6 } else { 0x7b_55b5 }),
        ThemeColor::BackgroundImage => {
            background_accent.map(|accent| if dark { accent.night } else { accent.day })
        }
        ThemeColor::Custom => Some(custom_primary),
    }
}

/// Returns the accent color displayed for one theme color option.
#[must_use]
pub fn option_color(
    color: ThemeColor,
    dark: bool,
    background_accent: Option<BackgroundAccent>,
    custom_primary: u32,
) -> u32 {
    if color == ThemeColor::BackgroundImage {
        return if dark { 0x88_8c92 } else { 0x9a_9ea6 };
    }
    let base = if dark {
        DARK_PALETTE.accent
    } else {
        LIGHT_PALETTE.accent
    };
    preset_color(color, dark, background_accent, custom_primary).unwrap_or(base)
}

const fn to_u8(value: f32) -> u8 {
    let clamped = value.round().clamp(0., 255.);
    // The value is clamped to the byte range before conversion.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let byte = clamped as u8;
    byte
}

fn rgb_to_hsl(color: u32) -> (f32, f32, f32) {
    let r = f32::from(channel(color, 16)) / 255.;
    let g = f32::from(channel(color, 8)) / 255.;
    let b = f32::from(channel(color, 0)) / 255.;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = f32::midpoint(max, min);
    if (max - min).abs() < f32::EPSILON {
        return (0., 0., lightness);
    }
    let delta = max - min;
    let saturation = if lightness > 0.5 {
        delta / (2. - max - min)
    } else {
        delta / (max + min)
    };
    let hue = if (max - r).abs() < f32::EPSILON {
        ((g - b) / delta).rem_euclid(6.)
    } else if (max - g).abs() < f32::EPSILON {
        (b - r) / delta + 2.
    } else {
        (r - g) / delta + 4.
    } / 6.;
    (
        hue.rem_euclid(1.),
        saturation.clamp(0., 1.),
        lightness.clamp(0., 1.),
    )
}

fn hsl_to_rgb(hue: f32, saturation: f32, lightness: f32) -> u32 {
    let hue = hue.rem_euclid(1.);
    if saturation <= f32::EPSILON {
        let value = to_u8(lightness * 255.);
        return (u32::from(value) << 16) | (u32::from(value) << 8) | u32::from(value);
    }
    let q = if lightness < 0.5 {
        lightness * (1. + saturation)
    } else {
        lightness.mul_add(-saturation, lightness + saturation)
    };
    let p = 2.0_f32.mul_add(lightness, -q);
    let channel_value = |mut t: f32| -> f32 {
        t = t.rem_euclid(1.);
        if t < 1. / 6. {
            ((q - p) * 6.).mul_add(t, p)
        } else if t < 0.5 {
            q
        } else if t < 2. / 3. {
            ((q - p) * (2. / 3. - t)).mul_add(6., p)
        } else {
            p
        }
    };
    let red = to_u8(channel_value(hue + 1. / 3.) * 255.);
    let green = to_u8(channel_value(hue) * 255.);
    let blue = to_u8(channel_value(hue - 1. / 3.) * 255.);
    (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue)
}

fn tint_neutral(color: u32, hue: f32, saturation: f32) -> u32 {
    let (_, _, lightness) = rgb_to_hsl(color);
    hsl_to_rgb(hue, saturation, lightness)
}

fn tint_surface(color: u32, hue: f32, saturation: f32, lightness_cap: Option<f32>) -> u32 {
    let (_, _, mut lightness) = rgb_to_hsl(color);
    if let Some(cap) = lightness_cap {
        lightness = lightness.min(cap);
    }
    hsl_to_rgb(hue, saturation, lightness)
}

fn average_sample(red: u64, green: u64, blue: u64, count: u64) -> u32 {
    let red = u32::try_from(red / count).unwrap_or(0);
    let green = u32::try_from(green / count).unwrap_or(0);
    let blue = u32::try_from(blue / count).unwrap_or(0);
    (red << 16) | (green << 8) | blue
}

/// Samples light and dark accent colors from a decoded background image.
#[must_use]
pub fn background_accent(image: &DynamicImage) -> Option<BackgroundAccent> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let total = u64::from(width) * u64::from(height);
    let step = (total / 4096).max(1);
    let mut samples = Vec::new();
    let mut luma_sum = 0_u64;
    let mut index = 0_u64;
    while index < total {
        let x = u32::try_from(index % u64::from(width)).ok()?;
        let y = u32::try_from(index / u64::from(width)).ok()?;
        let pixel = image.get_pixel(x, y);
        let red = u64::from(pixel[0]);
        let green = u64::from(pixel[1]);
        let blue = u64::from(pixel[2]);
        let luma = (red * 77 + green * 150 + blue * 29) / 256;
        luma_sum += luma;
        samples.push((red, green, blue));
        index += step;
    }
    if samples.is_empty() {
        return None;
    }
    let average_luma = luma_sum / u64::try_from(samples.len()).ok()?;
    let mut bright = (0_u64, 0_u64, 0_u64, 0_u64);
    let mut dark = (0_u64, 0_u64, 0_u64, 0_u64);
    for &(red, green, blue) in &samples {
        let luma = (red * 77 + green * 150 + blue * 29) / 256;
        let slot = if luma >= average_luma {
            &mut bright
        } else {
            &mut dark
        };
        slot.0 += red;
        slot.1 += green;
        slot.2 += blue;
        slot.3 += 1;
    }
    let overall = (
        bright.0 + dark.0,
        bright.1 + dark.1,
        bright.2 + dark.2,
        bright.3 + dark.3,
    );
    let bright = if bright.3 == 0 { overall } else { bright };
    let dark = if dark.3 == 0 { overall } else { dark };
    let bright_color = average_sample(bright.0, bright.1, bright.2, bright.3);
    let dark_color = average_sample(dark.0, dark.1, dark.2, dark.3);
    let (bright_hue, bright_saturation, _) = rgb_to_hsl(bright_color);
    let (dark_hue, dark_saturation, dark_lightness) = rgb_to_hsl(dark_color);
    let saturation = bright_saturation.max(dark_saturation);
    if saturation < 0.04 {
        return None;
    }
    let saturation = (saturation * 1.6).clamp(0.35, 0.8);
    let day = hsl_to_rgb(dark_hue, saturation, dark_lightness.clamp(0.32, 0.5));
    let night = hsl_to_rgb(bright_hue, saturation, 0.64);
    Some(BackgroundAccent { day, night })
}

/// Returns a raised surface color tinted toward the active accent hue.
#[must_use]
pub fn bg_popup() -> u32 {
    let palette = palette();
    let (hue, saturation, _) = rgb_to_hsl(palette.accent);
    let (_, _, lightness) = rgb_to_hsl(palette.bg_raised);
    let saturation = if saturation < 0.05 {
        0.06
    } else {
        (saturation * 0.35).clamp(0.06, 0.2)
    };
    hsl_to_rgb(hue, saturation, lightness)
}

/// Returns a popup border color tinted toward the active accent hue.
#[must_use]
pub fn line_popup() -> u32 {
    let palette = palette();
    let (hue, saturation, _) = rgb_to_hsl(palette.accent);
    let (_, _, lightness) = rgb_to_hsl(palette.line_strong);
    let saturation = if saturation < 0.05 {
        0.08
    } else {
        (saturation * 0.45).clamp(0.08, 0.24)
    };
    hsl_to_rgb(hue, saturation, lightness)
}

/// Returns a dark translucent scrim tinted toward the active accent hue.
#[must_use]
pub fn scrim(alpha: f32) -> Hsla {
    let palette = palette();
    let (hue, _, _) = rgb_to_hsl(palette.accent);
    tone(hsl_to_rgb(hue, 0.18, 0.04), alpha)
}

/// Returns a shade at an angular offset from the active accent hue.
#[must_use]
pub fn hue_color(offset_degrees: f32, saturation: f32) -> u32 {
    let palette = palette();
    let (hue, _, _) = rgb_to_hsl(palette.accent);
    let lightness = if is_dark() { 0.62 } else { 0.45 };
    hsl_to_rgb(
        hue + offset_degrees / 360.,
        saturation.clamp(0.15, 0.8),
        lightness,
    )
}

/// Returns an input field background tinted toward the active accent hue.
#[must_use]
pub fn bg_input() -> u32 {
    let palette = palette();
    let (hue, saturation, _) = rgb_to_hsl(palette.accent);
    let (_, _, lightness) = rgb_to_hsl(palette.bg_editor);
    let saturation = if saturation < 0.05 {
        0.04
    } else {
        (saturation * 0.25).clamp(0.04, 0.14)
    };
    hsl_to_rgb(hue, saturation, lightness)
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
    let (hue, saturation, _) = rgb_to_hsl(palette.accent);
    if saturation >= 0.05 {
        let haze = (saturation * 0.5).clamp(0.1, 0.28);
        palette.bg_chrome = tint_surface(palette.bg_chrome, hue, haze * 0.85, None);
        if options.color != ThemeColor::Custom {
            palette.bg_editor = tint_surface(palette.bg_editor, hue, haze, Some(0.95));
        }
        palette.bg_raised = tint_surface(palette.bg_raised, hue, haze * 1.05, None);
        palette.bg_hover = tint_surface(palette.bg_hover, hue, haze * 1.25, None);
        palette.bg_active = tint_surface(palette.bg_active, hue, haze * 1.45, None);
        palette.line = tint_surface(palette.line, hue, haze * 0.9, None);
        palette.line_strong = tint_surface(palette.line_strong, hue, haze * 1.1, None);
        let focus_saturation = (saturation * 0.7).clamp(0.25, 0.6);
        palette.line_focus = tint_surface(palette.line_focus, hue, focus_saturation, None);
        palette.code_block_bg = tint_surface(palette.code_block_bg, hue, haze * 0.75, None);
        palette.ring_track = tint_surface(palette.ring_track, hue, haze * 0.85, None);
        palette.fg = tint_neutral(palette.fg, hue, 0.08);
        palette.fg_strong = tint_neutral(palette.fg_strong, hue, 0.06);
        palette.fg_dim = tint_neutral(palette.fg_dim, hue, 0.1);
        palette.fg_faint = tint_neutral(palette.fg_faint, hue, 0.08);
        palette.inline_code_fg = tint_neutral(palette.inline_code_fg, hue, 0.1);
        palette.code_block_fg = tint_neutral(palette.code_block_fg, hue, 0.08);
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
        theme.colors.scrollbar = tone(bg_editor(), 0.0);
        theme.colors.scrollbar_thumb = rgb(accent()).into();
        theme.colors.scrollbar_thumb_hover = tone(accent(), 0.82);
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
