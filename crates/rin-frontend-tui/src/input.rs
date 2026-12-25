//! Character-indexed text editing state for the input box and modal fields.
//!
//! A small explicit buffer keeps cursor movement and paste handling independent
//! of a widget crate, so modal fields and the main queue share one editing
//! implementation.

/// Editable text with a cursor measured in characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextInput {
    chars: Vec<char>,
    cursor: usize,
    multiline: bool,
    preferred_col: Option<usize>,
}

impl TextInput {
    /// Creates an empty buffer.
    #[must_use]
    pub const fn new(multiline: bool) -> Self {
        Self {
            chars: Vec::new(),
            cursor: 0,
            multiline,
            preferred_col: None,
        }
    }

    /// Creates a buffer initialized with `text`.
    #[must_use]
    pub fn with_text(text: &str, multiline: bool) -> Self {
        Self {
            chars: normalized_chars(text, multiline),
            cursor: 0,
            multiline,
            preferred_col: None,
        }
    }

    /// Returns whether the buffer has no characters.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Returns the text as a string.
    #[must_use]
    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }

    /// Returns the number of characters.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.chars.len()
    }

    /// Returns the cursor position as a character index.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns the cursor position as a UTF-8 byte offset in [`Self::value`].
    #[must_use]
    pub fn byte_cursor(&self) -> usize {
        self.chars
            .iter()
            .take(self.cursor)
            .map(|ch| ch.len_utf8())
            .sum()
    }

    /// Converts a byte offset in the current text to a character index.
    #[must_use]
    pub fn char_index_from_byte(&self, byte: usize) -> usize {
        let mut offset = 0;
        for (index, ch) in self.chars.iter().enumerate() {
            if offset >= byte {
                return index;
            }
            offset += ch.len_utf8();
        }
        self.chars.len()
    }

    /// Returns whether the buffer accepts line breaks.
    #[must_use]
    pub const fn multiline(&self) -> bool {
        self.multiline
    }

    /// Replaces the text and moves the cursor to its end.
    pub fn set_text(&mut self, text: &str) {
        self.chars = normalized_chars(text, self.multiline);
        self.cursor = self.chars.len();
        self.preferred_col = None;
    }

    /// Replaces the text, mapping the cursor through the changed region.
    pub fn replace_mapped(&mut self, text: &str) {
        let new_chars = normalized_chars(text, self.multiline);
        self.cursor = map_cursor(&self.chars, &new_chars, self.cursor);
        self.chars = new_chars;
        self.preferred_col = None;
    }

    /// Sets the cursor to a character index, clamped to the text.
    pub fn set_cursor(&mut self, cursor: usize) {
        self.cursor = cursor.min(self.chars.len());
        self.preferred_col = None;
    }

    /// Inserts one character at the cursor.
    pub fn insert_char(&mut self, ch: char) {
        if ch == '\r' {
            return;
        }
        let ch = if ch == '\n' && !self.multiline {
            ' '
        } else {
            ch
        };
        self.chars.insert(self.cursor, ch);
        self.cursor += 1;
        self.preferred_col = None;
    }

    /// Inserts a string at the cursor, normalizing line endings for the mode.
    pub fn insert_str(&mut self, text: &str) {
        let inserted = normalized_chars(text, self.multiline);
        let count = inserted.len();
        self.chars.splice(self.cursor..self.cursor, inserted);
        self.cursor += count;
        self.preferred_col = None;
    }

    /// Inserts a line break in multiline mode and does nothing in single-line mode.
    pub fn insert_newline(&mut self) {
        if self.multiline {
            self.chars.insert(self.cursor, '\n');
            self.cursor += 1;
            self.preferred_col = None;
        }
    }

    /// Removes the character before the cursor.
    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.chars.remove(self.cursor);
            self.preferred_col = None;
        }
    }

    /// Removes the character at the cursor.
    pub fn delete(&mut self) {
        if self.cursor < self.chars.len() {
            self.chars.remove(self.cursor);
            self.preferred_col = None;
        }
    }

    /// Moves the cursor one character left.
    pub const fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
        self.preferred_col = None;
    }

    /// Moves the cursor one character right.
    pub const fn right(&mut self) {
        if self.cursor < self.chars.len() {
            self.cursor += 1;
        }
        self.preferred_col = None;
    }

    /// Moves the cursor one logical line up, keeping a preferred column.
    pub fn up(&mut self) {
        let start = self.line_start(self.cursor);
        let col = self.cursor - start;
        let wanted = self.preferred_col.unwrap_or(col);
        if start == 0 {
            self.cursor = 0;
            self.preferred_col = Some(wanted);
            return;
        }
        let previous_end = start - 1;
        let previous_start = self.line_start(previous_end);
        let line_len = previous_end - previous_start;
        self.cursor = previous_start + wanted.min(line_len);
        self.preferred_col = Some(wanted);
    }

    /// Moves the cursor one logical line down, keeping a preferred column.
    pub fn down(&mut self) {
        let start = self.line_start(self.cursor);
        let end = self.line_end(self.cursor);
        let col = self.cursor - start;
        let wanted = self.preferred_col.unwrap_or(col);
        if end >= self.chars.len() {
            self.cursor = self.chars.len();
            self.preferred_col = Some(wanted);
            return;
        }
        let next_start = end + 1;
        let next_end = self.line_end(next_start);
        let line_len = next_end - next_start;
        self.cursor = next_start + wanted.min(line_len);
        self.preferred_col = Some(wanted);
    }

    /// Moves the cursor to the start of its logical line.
    pub fn home(&mut self) {
        self.cursor = self.line_start(self.cursor);
        self.preferred_col = None;
    }

    /// Moves the cursor to the end of its logical line.
    pub fn end(&mut self) {
        self.cursor = self.line_end(self.cursor);
        self.preferred_col = None;
    }

    /// Moves the cursor to the start of the previous word.
    pub fn word_left(&mut self) {
        while self.cursor > 0 && self.chars[self.cursor - 1].is_whitespace() {
            self.cursor -= 1;
        }
        while self.cursor > 0 && !self.chars[self.cursor - 1].is_whitespace() {
            self.cursor -= 1;
        }
        self.preferred_col = None;
    }

    /// Moves the cursor to the end of the next word.
    pub fn word_right(&mut self) {
        while self.cursor < self.chars.len() && self.chars[self.cursor].is_whitespace() {
            self.cursor += 1;
        }
        while self.cursor < self.chars.len() && !self.chars[self.cursor].is_whitespace() {
            self.cursor += 1;
        }
        self.preferred_col = None;
    }

    /// Finds the start index of the logical line containing `index`.
    fn line_start(&self, index: usize) -> usize {
        self.chars[..index]
            .iter()
            .rposition(|ch| *ch == '\n')
            .map_or(0, |position| position + 1)
    }

    /// Finds the end index of the logical line containing `index`.
    fn line_end(&self, index: usize) -> usize {
        self.chars[index..]
            .iter()
            .position(|ch| *ch == '\n')
            .map_or(self.chars.len(), |offset| index + offset)
    }
}

/// Normalizes line endings and folds newlines to spaces in single-line mode.
fn normalized_chars(text: &str, multiline: bool) -> Vec<char> {
    let mut chars = Vec::with_capacity(text.len());
    let mut previous_cr = false;
    for ch in text.chars() {
        if ch == '\r' {
            if multiline {
                chars.push('\n');
            } else {
                chars.push(' ');
            }
            previous_cr = true;
            continue;
        }
        if ch == '\n' {
            if !previous_cr {
                chars.push(if multiline { '\n' } else { ' ' });
            }
            previous_cr = false;
            continue;
        }
        chars.push(ch);
        previous_cr = false;
    }
    chars
}

/// Maps a cursor through a text replacement using common prefix and suffix.
fn map_cursor(old: &[char], new: &[char], cursor: usize) -> usize {
    let old_len = old.len();
    let new_len = new.len();
    let position = cursor.min(old_len);
    if old == new {
        return position.min(new_len);
    }
    let mut prefix = 0;
    while prefix < old_len && prefix < new_len && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_len - prefix
        && suffix < new_len - prefix
        && old[old_len - 1 - suffix] == new[new_len - 1 - suffix]
    {
        suffix += 1;
    }
    if prefix == 0 && suffix == 0 && old_len > 0 && new_len > 0 {
        return new_len;
    }
    if position == old_len {
        return new_len;
    }
    let old_end = old_len - suffix;
    let new_end = new_len - suffix;
    if position <= prefix {
        return position.min(new_len);
    }
    if position >= old_end {
        return new_end + (position - old_end);
    }
    new_end.min(new_len)
}

#[cfg(test)]
mod tests {
    use super::TextInput;

    #[test]
    fn edits_chinese_text_and_moves_by_character() {
        let mut input = TextInput::with_text("a你b", false);
        input.set_cursor(2);
        input.insert_char('好');
        assert_eq!(input.value(), "a你好b");
        assert_eq!(input.cursor(), 3);
        assert_eq!(input.byte_cursor(), "a你".len() + "好".len());
        input.backspace();
        assert_eq!(input.value(), "a你b");
        input.delete();
        assert_eq!(input.value(), "a你");
    }

    #[test]
    fn normalizes_newlines_for_single_and_multiline_modes() {
        let single = TextInput::with_text("a\r\nb\rc", false);
        assert_eq!(single.value(), "a b c");
        let multi = TextInput::with_text("a\r\nb\rc", true);
        assert_eq!(multi.value(), "a\nb\nc");
        let mut input = TextInput::with_text("ab", true);
        input.set_cursor(1);
        input.insert_newline();
        assert_eq!(input.value(), "a\nb");
    }

    #[test]
    fn pastes_text_and_keeps_preferred_column() {
        let mut input = TextInput::with_text("abcd\nxy\nwxyz", true);
        input.set_cursor(3);
        input.down();
        assert_eq!(input.cursor(), 7);
        input.down();
        assert_eq!(input.cursor(), 11);
        input.up();
        assert_eq!(input.cursor(), 7);
        input.insert_str("12");
        assert_eq!(input.value(), "abcd\nxy12\nwxyz");
        assert_eq!(input.cursor(), 9);
    }

    #[test]
    fn moves_by_words_and_lines() {
        let mut input = TextInput::with_text("one two\nthree", true);
        input.word_right();
        assert_eq!(input.cursor(), 3);
        input.word_right();
        assert_eq!(input.cursor(), 7);
        input.right();
        input.home();
        assert_eq!(input.cursor(), 8);
        input.end();
        assert_eq!(input.cursor(), 13);
        input.word_left();
        assert_eq!(input.cursor(), 8);
        input.word_left();
        assert_eq!(input.cursor(), 4);
    }

    #[test]
    fn maps_cursor_through_replacement() {
        let mut input = TextInput::with_text("hello", false);
        input.set_cursor(3);
        input.replace_mapped("Xhello");
        assert_eq!(input.cursor(), 4);
        let mut changed = TextInput::with_text("abcdef", false);
        changed.set_cursor(4);
        changed.replace_mapped("abef");
        assert_eq!(changed.cursor(), 2);
        let mut replaced = TextInput::with_text("abc", false);
        replaced.set_cursor(1);
        replaced.replace_mapped("xyz");
        assert_eq!(replaced.cursor(), 3);
    }

    #[test]
    fn converts_between_byte_and_character_cursors() {
        let input = TextInput::with_text("a你b", false);
        assert_eq!(input.char_index_from_byte(0), 0);
        assert_eq!(input.char_index_from_byte(1), 1);
        assert_eq!(input.char_index_from_byte(4), 2);
        assert_eq!(input.char_index_from_byte(99), 3);
    }
}
