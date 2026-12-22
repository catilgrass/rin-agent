//! ANSI escape handling: plain text for the model and styled spans for the UI.

use vte::ansi::{Attr, Color, Handler, Processor, StdSyncHandler};

/// Terminal color of an [`AnsiSpan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnsiColor {
    /// One of the 16 named ANSI colors, 0 to 15.
    Named(u8),
    /// One of the 256 palette indices.
    Indexed(u8),
    /// A direct RGB color.
    Rgb(u8, u8, u8),
}

/// Emphasis attributes of an [`AnsiSpan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnsiAttributes(u8);

impl AnsiAttributes {
    /// Bold SGR attribute.
    pub const BOLD: Self = Self(1);
    /// Dim SGR attribute.
    pub const DIM: Self = Self(2);
    /// Italic SGR attribute.
    pub const ITALIC: Self = Self(4);
    /// Underline SGR attribute.
    pub const UNDERLINE: Self = Self(8);

    /// Returns whether every attribute in `other` is set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Sets the attributes of `other`.
    pub const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Clears the attributes of `other`.
    pub const fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    /// Returns whether no attribute is set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// One run of plain text that shares a terminal style.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AnsiSpan {
    /// Plain text of the run, including line breaks.
    pub text: String,
    /// Foreground color; `None` uses the default foreground.
    pub foreground: Option<AnsiColor>,
    /// Background color; `None` uses the default background.
    pub background: Option<AnsiColor>,
    /// Emphasis attributes such as bold or underline.
    pub attributes: AnsiAttributes,
}

impl AnsiSpan {
    /// Returns whether the span carries no style of its own.
    #[must_use]
    pub const fn is_plain(&self) -> bool {
        self.foreground.is_none() && self.background.is_none() && self.attributes.is_empty()
    }
}

/// Removes ANSI escape sequences, keeping the plain text.
#[must_use]
pub fn strip_ansi(text: &str) -> String {
    let mut handler = PlainHandler::default();
    let mut processor = Processor::<StdSyncHandler>::default();
    processor.advance(&mut handler, text.as_bytes());
    handler.text
}

/// Splits ANSI text into runs of plain text with the style of each run.
#[must_use]
pub fn parse_ansi(text: &str) -> Vec<AnsiSpan> {
    let mut handler = SpanHandler::default();
    let mut processor = Processor::<StdSyncHandler>::default();
    processor.advance(&mut handler, text.as_bytes());
    handler.spans
}

/// Renders styled spans back into ANSI text.
#[must_use]
pub fn encode_ansi(spans: &[AnsiSpan]) -> String {
    let mut out = String::new();
    let mut styled = false;
    for span in spans {
        let codes = sgr_codes(span);
        if codes.is_empty() {
            if styled {
                out.push_str("\x1b[0m");
                styled = false;
            }
        } else {
            out.push_str("\x1b[0;");
            out.push_str(&codes);
            out.push('m');
            styled = true;
        }
        out.push_str(&span.text);
    }
    if styled {
        out.push_str("\x1b[0m");
    }
    out
}

/// Keeps the last `max_chars` visible characters of ANSI text with their
/// styles, never cutting inside an escape sequence.
#[must_use]
pub fn tail_ansi(text: &str, max_chars: usize) -> String {
    let spans = parse_ansi(text);
    let total: usize = spans.iter().map(|span| span.text.chars().count()).sum();
    if total <= max_chars {
        return text.to_string();
    }
    let mut drop_chars = total - max_chars;
    let mut kept: Vec<AnsiSpan> = Vec::new();
    for span in spans {
        let count = span.text.chars().count();
        if drop_chars >= count {
            drop_chars -= count;
            continue;
        }
        let text = if drop_chars == 0 {
            span.text
        } else {
            span.text.chars().skip(drop_chars).collect()
        };
        drop_chars = 0;
        kept.push(AnsiSpan { text, ..span });
    }
    encode_ansi(&kept)
}

fn sgr_codes(span: &AnsiSpan) -> String {
    let mut codes: Vec<String> = Vec::new();
    if span.attributes.contains(AnsiAttributes::BOLD) {
        codes.push("1".to_string());
    }
    if span.attributes.contains(AnsiAttributes::DIM) {
        codes.push("2".to_string());
    }
    if span.attributes.contains(AnsiAttributes::ITALIC) {
        codes.push("3".to_string());
    }
    if span.attributes.contains(AnsiAttributes::UNDERLINE) {
        codes.push("4".to_string());
    }
    if let Some(color) = span.foreground {
        codes.push(color_code(color, false));
    }
    if let Some(color) = span.background {
        codes.push(color_code(color, true));
    }
    codes.join(";")
}

fn color_code(color: AnsiColor, background: bool) -> String {
    match color {
        AnsiColor::Named(index) if index < 8 => {
            let base = if background { 40 } else { 30 };
            (base + u32::from(index)).to_string()
        }
        AnsiColor::Named(index) => {
            let base = if background { 100 } else { 90 };
            (base + u32::from(index - 8)).to_string()
        }
        AnsiColor::Indexed(index) => format!("{};5;{index}", if background { 48 } else { 38 }),
        AnsiColor::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", if background { 48 } else { 38 }),
    }
}

fn ansi_color(color: Color) -> Option<AnsiColor> {
    match color {
        Color::Named(named) => match named as usize {
            index @ 0..=15 => u8::try_from(index).ok().map(AnsiColor::Named),
            index @ 259..=266 => u8::try_from(index - 259).ok().map(AnsiColor::Named),
            _ => None,
        },
        Color::Indexed(index) => Some(AnsiColor::Indexed(index)),
        Color::Spec(rgb) => Some(AnsiColor::Rgb(rgb.r, rgb.g, rgb.b)),
    }
}

#[derive(Default)]
struct PlainHandler {
    text: String,
    line_start: usize,
}

impl Handler for PlainHandler {
    fn input(&mut self, c: char) {
        self.text.push(c);
    }

    fn linefeed(&mut self) {
        self.text.push('\n');
        self.line_start = self.text.len();
    }

    fn carriage_return(&mut self) {
        self.text.truncate(self.line_start);
    }

    fn put_tab(&mut self, count: u16) {
        for _ in 0..count {
            self.text.push('\t');
        }
    }
}

#[derive(Default)]
struct SpanHandler {
    spans: Vec<AnsiSpan>,
    visible: usize,
    line_start: usize,
    foreground: Option<AnsiColor>,
    background: Option<AnsiColor>,
    attributes: AnsiAttributes,
}

impl SpanHandler {
    fn push(&mut self, text: &str) {
        if let Some(last) = self.spans.last_mut()
            && last.foreground == self.foreground
            && last.background == self.background
            && last.attributes == self.attributes
        {
            last.text.push_str(text);
            return;
        }
        self.spans.push(AnsiSpan {
            text: text.to_string(),
            foreground: self.foreground,
            background: self.background,
            attributes: self.attributes,
        });
    }

    fn push_char(&mut self, c: char) {
        let mut buffer = [0_u8; 4];
        self.push(c.encode_utf8(&mut buffer));
        self.visible += 1;
    }

    const fn reset_style(&mut self) {
        self.foreground = None;
        self.background = None;
        self.attributes = AnsiAttributes(0);
    }

    fn truncate_to(&mut self, keep: usize) {
        let mut remaining = keep;
        let mut retained: Vec<AnsiSpan> = Vec::new();
        for span in self.spans.drain(..) {
            if remaining == 0 {
                break;
            }
            let count = span.text.chars().count();
            if remaining >= count {
                remaining -= count;
                retained.push(span);
            } else {
                let text: String = span.text.chars().take(remaining).collect();
                retained.push(AnsiSpan { text, ..span });
                remaining = 0;
            }
        }
        self.spans = retained;
        self.visible = keep;
    }
}

impl Handler for SpanHandler {
    fn input(&mut self, c: char) {
        self.push_char(c);
    }

    fn linefeed(&mut self) {
        self.push_char('\n');
        self.line_start = self.visible;
    }

    fn carriage_return(&mut self) {
        let keep = self.line_start;
        self.truncate_to(keep);
    }

    fn put_tab(&mut self, count: u16) {
        for _ in 0..count {
            self.push_char('\t');
        }
    }

    fn terminal_attribute(&mut self, attr: Attr) {
        match attr {
            Attr::Reset => self.reset_style(),
            Attr::Bold => self.attributes.insert(AnsiAttributes::BOLD),
            Attr::Dim => self.attributes.insert(AnsiAttributes::DIM),
            Attr::Italic => self.attributes.insert(AnsiAttributes::ITALIC),
            Attr::Underline
            | Attr::DoubleUnderline
            | Attr::Undercurl
            | Attr::DottedUnderline
            | Attr::DashedUnderline => self.attributes.insert(AnsiAttributes::UNDERLINE),
            Attr::CancelBold => self.attributes.remove(AnsiAttributes::BOLD),
            Attr::CancelBoldDim => {
                self.attributes.remove(AnsiAttributes::BOLD);
                self.attributes.remove(AnsiAttributes::DIM);
            }
            Attr::CancelItalic => self.attributes.remove(AnsiAttributes::ITALIC),
            Attr::CancelUnderline => self.attributes.remove(AnsiAttributes::UNDERLINE),
            Attr::Foreground(color) => self.foreground = ansi_color(color),
            Attr::Background(color) => self.background = ansi_color(color),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AnsiAttributes, AnsiColor, AnsiSpan, encode_ansi, parse_ansi, strip_ansi, tail_ansi,
    };

    #[test]
    fn strips_escape_sequences_and_carriage_returns() {
        assert_eq!(
            strip_ansi("\x1b[31mred\x1b[0m plain \x1b[38;2;1;2;3mrgb\x1b[0m"),
            "red plain rgb"
        );
        assert_eq!(strip_ansi("10%\r100%\n"), "100%\n");
    }

    #[test]
    fn parses_styled_spans() {
        let spans = parse_ansi("\x1b[1;31mred\x1b[0m tail");
        assert_eq!(
            spans,
            vec![
                AnsiSpan {
                    text: "red".to_string(),
                    foreground: Some(AnsiColor::Named(1)),
                    background: None,
                    attributes: AnsiAttributes::BOLD,
                },
                AnsiSpan {
                    text: " tail".to_string(),
                    ..AnsiSpan::default()
                },
            ]
        );
        let encoded = encode_ansi(&spans);
        assert_eq!(parse_ansi(&encoded), spans);
    }

    #[test]
    fn keeps_the_styled_tail_without_breaking_escapes() {
        let text = format!("\x1b[32m{}\x1b[0m\x1b[31mtail\x1b[0m", "x".repeat(20));
        let tail = tail_ansi(&text, 6);
        assert_eq!(strip_ansi(&tail), "xxtail");
        let spans = parse_ansi(&tail);
        let last = spans.last().expect("tail span");
        assert_eq!(last.foreground, Some(AnsiColor::Named(1)));
        assert_eq!(last.text, "tail");
        assert_eq!(tail_ansi("short", 10), "short");
    }
}
