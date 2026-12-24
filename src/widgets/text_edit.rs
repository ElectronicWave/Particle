use ratail::InputEvent;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditEvent {
    Unhandled,
    Changed,
    Submit,
    Cancel,
}

/// Line editor state shared by settings panes and future input widgets.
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

    pub fn handle_input(&mut self, input: &InputEvent) -> EditEvent {
        match input {
            InputEvent::Paste(text) => {
                let sanitized = text.replace(['\r', '\n'], "");
                if sanitized.is_empty() {
                    return EditEvent::Unhandled;
                }
                self.input.insert_str(self.cursor, &sanitized);
                self.cursor += sanitized.len();
                EditEvent::Changed
            }
            InputEvent::Key(key) => {
                if key.modifiers.contains(KeyModifiers::ALT) {
                    return EditEvent::Unhandled;
                }

                if key.modifiers.contains(KeyModifiers::CONTROL) {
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
                    KeyCode::Char(character) => {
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
            EditEvent::Changed
        } else {
            EditEvent::Changed
        }
    }

    fn move_right(&mut self) -> EditEvent {
        if let Some(next) = self.next_boundary() {
            self.cursor = next;
        }
        EditEvent::Changed
    }

    fn move_home(&mut self) -> EditEvent {
        self.cursor = 0;
        EditEvent::Changed
    }

    fn move_end(&mut self) -> EditEvent {
        self.cursor = self.input.len();
        EditEvent::Changed
    }

    fn delete_before_cursor(&mut self) -> EditEvent {
        if let Some(prev) = self.prev_boundary() {
            self.input.drain(prev..self.cursor);
            self.cursor = prev;
        }
        EditEvent::Changed
    }

    fn delete_at_cursor(&mut self) -> EditEvent {
        if let Some(next) = self.next_boundary() {
            self.input.drain(self.cursor..next);
        }
        EditEvent::Changed
    }

    fn clear_before_cursor(&mut self) -> EditEvent {
        if self.cursor > 0 {
            self.input.drain(..self.cursor);
            self.cursor = 0;
        }
        EditEvent::Changed
    }

    fn clear_after_cursor(&mut self) -> EditEvent {
        if self.cursor < self.input.len() {
            self.input.truncate(self.cursor);
        }
        EditEvent::Changed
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
        }
        EditEvent::Changed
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
