use ratail::InputEvent;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditEvent {
    Unhandled,
    Moved,
    Changed,
    Submit,
    Cancel,
}

/// Line editor state shared across settings, search bars, and prompt modals.
#[derive(Debug, Clone)]
pub struct TextEdit {
    input: String,
    /// Byte index in `input`, always positioned on a UTF-8 char boundary.
    cursor: usize,
}

impl TextEdit {
    pub fn new(input: String) -> Self {
        let cursor = input.len();
        Self { input, cursor }
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn cursor_display(&self) -> String {
        let cursor = self.cursor.min(self.input.len());
        let (before, after) = self.input.split_at(cursor);
        if after.is_empty() {
            format!("{before}█")
        } else {
            format!("{before}▏{after}")
        }
    }

    pub fn masked_cursor_display(&self) -> String {
        let cursor = self.cursor.min(self.input.len());
        let before_count = self.input[..cursor].chars().count();
        let after_count = self.input[cursor..].chars().count();
        if after_count == 0 {
            format!("{}█", "•".repeat(before_count))
        } else {
            format!("{}▏{}", "•".repeat(before_count), "•".repeat(after_count))
        }
    }

    /// Renders the input with cursor constrained to `max_width` display columns.
    pub fn visible_display(&self, max_width: usize) -> String {
        let full = self.cursor_display();
        if max_width == 0 {
            return String::new();
        }
        let mut total = 0usize;
        for ch in full.chars() {
            total += UnicodeWidthChar::width(ch).unwrap_or(0);
        }
        if total <= max_width {
            return full;
        }
        let cursor = self.cursor.min(self.input.len());
        let (before, after) = self.input.split_at(cursor);
        let cursor_glyph = if after.is_empty() { '█' } else { '▏' };
        let budget = max_width.saturating_sub(1);
        let mut kept_before = Vec::new();
        let mut width_before = 0usize;
        for ch in before.chars().rev() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if width_before + w > budget {
                break;
            }
            width_before += w;
            kept_before.push(ch);
        }
        kept_before.reverse();
        let mut out: String = kept_before.into_iter().collect();
        out.push(cursor_glyph);
        let mut remaining = budget.saturating_sub(width_before);
        for ch in after.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if w > remaining {
                break;
            }
            remaining -= w;
            out.push(ch);
        }
        out
    }

    pub fn handle_input(&mut self, input: &InputEvent) -> EditEvent {
        match input {
            InputEvent::Paste(text) => {
                let sanitized: String = text
                    .chars()
                    .filter(|ch| !ch.is_control() || *ch == '\r' || *ch == '\n')
                    .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
                    .collect();
                let sanitized = sanitized.trim_matches('\0');
                if sanitized.is_empty() {
                    return EditEvent::Unhandled;
                }
                self.input.insert_str(self.cursor, sanitized);
                self.cursor += sanitized.len();
                EditEvent::Changed
            }
            InputEvent::Key(key) => {
                // Allow Windows AltGr characters (which arrive with CTRL | ALT).
                let is_alt_gr = key
                    .modifiers
                    .contains(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && matches!(key.code, KeyCode::Char(_));
                if !is_alt_gr && key.modifiers.contains(KeyModifiers::ALT) {
                    return EditEvent::Unhandled;
                }

                if !is_alt_gr && key.modifiers.contains(KeyModifiers::CONTROL) {
                    return match key.code {
                        KeyCode::Char('a' | 'A') => self.move_home(),
                        KeyCode::Char('e' | 'E') => self.move_end(),
                        KeyCode::Char('u' | 'U') => self.clear_before_cursor(),
                        KeyCode::Char('k' | 'K') => self.clear_after_cursor(),
                        KeyCode::Char('w' | 'W') => self.delete_word_before_cursor(),
                        _ => EditEvent::Unhandled,
                    };
                }

                match key.code {
                    KeyCode::Esc => EditEvent::Cancel,
                    KeyCode::Enter => EditEvent::Submit,
                    KeyCode::Left => self.move_left(),
                    KeyCode::Right => self.move_right(),
                    KeyCode::Home => self.move_home(),
                    KeyCode::End => self.move_end(),
                    KeyCode::Backspace => self.delete_before_cursor(),
                    KeyCode::Delete => self.delete_at_cursor(),
                    KeyCode::Char(character) if !character.is_control() => {
                        self.input.insert(self.cursor, character);
                        self.cursor += character.len_utf8();
                        EditEvent::Changed
                    }
                    _ => EditEvent::Unhandled,
                }
            }
            InputEvent::Mouse(_) => EditEvent::Unhandled,
        }
    }

    fn move_left(&mut self) -> EditEvent {
        if let Some(prev) = self.prev_boundary() {
            self.cursor = prev;
        }
        EditEvent::Moved
    }

    fn move_right(&mut self) -> EditEvent {
        if let Some(next) = self.next_boundary() {
            self.cursor = next;
        }
        EditEvent::Moved
    }

    fn move_home(&mut self) -> EditEvent {
        self.cursor = 0;
        EditEvent::Moved
    }

    fn move_end(&mut self) -> EditEvent {
        self.cursor = self.input.len();
        EditEvent::Moved
    }

    fn delete_before_cursor(&mut self) -> EditEvent {
        if let Some(prev) = self.prev_boundary() {
            self.input.drain(prev..self.cursor);
            self.cursor = prev;
            return EditEvent::Changed;
        }
        EditEvent::Moved
    }

    fn delete_at_cursor(&mut self) -> EditEvent {
        if let Some(next) = self.next_boundary() {
            self.input.drain(self.cursor..next);
            return EditEvent::Changed;
        }
        EditEvent::Moved
    }

    fn clear_before_cursor(&mut self) -> EditEvent {
        if self.cursor > 0 {
            self.input.drain(..self.cursor);
            self.cursor = 0;
            return EditEvent::Changed;
        }
        EditEvent::Moved
    }

    fn clear_after_cursor(&mut self) -> EditEvent {
        if self.cursor < self.input.len() {
            self.input.truncate(self.cursor);
            return EditEvent::Changed;
        }
        EditEvent::Moved
    }

    fn delete_word_before_cursor(&mut self) -> EditEvent {
        let before = &self.input[..self.cursor];
        let trimmed_end = before.trim_end_matches(char::is_whitespace).len();
        let word_start = before[..trimmed_end]
            .rfind(char::is_whitespace)
            .map(|idx| idx + before[idx..].chars().next().map_or(0, char::len_utf8))
            .unwrap_or(0);
        if word_start < self.cursor {
            self.input.drain(word_start..self.cursor);
            self.cursor = word_start;
            return EditEvent::Changed;
        }
        EditEvent::Moved
    }

    fn prev_boundary(&self) -> Option<usize> {
        self.input[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
    }

    fn next_boundary(&self) -> Option<usize> {
        self.input[self.cursor..]
            .chars()
            .next()
            .map(|ch| self.cursor + ch.len_utf8())
    }
}
