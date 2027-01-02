use ratail::{InputEvent, MouseKind};
use ratatui::{
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Position, Rect},
    widgets::ListState,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickActivation {
    Double,
    Reselect,
    Single,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListAction {
    Ignored,
    Changed,
    Activate(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Clamp,
    Wrap { len: usize },
}

/// Selection state shared by list-backed screens.
#[derive(Debug, Clone, Copy)]
pub struct ListSelection {
    state: ListState,
    boundary: Boundary,
    click_activation: ClickActivation,
    area: Rect,
    rendered_len: usize,
}

impl Default for ListSelection {
    fn default() -> Self {
        Self::clamp()
    }
}

impl ListSelection {
    pub fn clamp() -> Self {
        Self {
            state: ListState::default().with_selected(Some(0)),
            boundary: Boundary::Clamp,
            click_activation: ClickActivation::Double,
            area: Rect::ZERO,
            rendered_len: 0,
        }
    }

    pub fn wrap(selected: usize) -> Self {
        Self {
            state: ListState::default().with_selected(Some(selected)),
            boundary: Boundary::Wrap { len: 0 },
            click_activation: ClickActivation::Double,
            area: Rect::ZERO,
            rendered_len: 0,
        }
    }

    pub fn with_click_activation(mut self, activation: ClickActivation) -> Self {
        self.click_activation = activation;
        self
    }

    pub fn set_area(&mut self, area: Rect, len: usize) {
        self.area = area;
        self.set_len(len);
    }

    pub fn clear_area(&mut self) {
        self.area = Rect::ZERO;
        self.rendered_len = 0;
    }

    /// Returns the item index at terminal coordinates `(column, row)` inside
    /// the last rendered list area.
    pub fn row_at(&self, column: u16, row: u16) -> Option<usize> {
        if !self.area.contains(Position::new(column, row)) {
            return None;
        }
        let index = self.state.offset() + (row - self.area.y) as usize;
        (index < self.rendered_len).then_some(index)
    }

    pub fn selected(&self) -> Option<usize> {
        self.state.selected()
    }

    pub fn index(&self) -> usize {
        self.selected().unwrap_or_default()
    }

    pub fn offset(&self) -> usize {
        self.state.offset()
    }

    pub fn select(&mut self, selected: Option<usize>) {
        self.state.select(selected);
    }

    /// Updates the row count and keeps the selection in bounds.
    pub fn set_len(&mut self, len: usize) {
        self.rendered_len = len;
        if let Boundary::Wrap { len: wrap_len } = &mut self.boundary {
            *wrap_len = len;
        }
        if len == 0 {
            self.state.select(None);
            return;
        }
        let current = self.index().min(len - 1);
        self.state.select(Some(current));
    }

    pub fn next(&mut self) {
        match self.boundary {
            Boundary::Wrap { .. } => self.step(true),
            Boundary::Clamp => {
                if self.rendered_len == 0 {
                    self.state.select(None);
                } else {
                    let next = self.index().saturating_add(1).min(self.rendered_len - 1);
                    self.state.select(Some(next));
                }
            }
        }
    }

    pub fn previous(&mut self) {
        match self.boundary {
            Boundary::Wrap { .. } => self.step(false),
            Boundary::Clamp => {
                if self.rendered_len == 0 {
                    self.state.select(None);
                } else {
                    let prev = self.index().saturating_sub(1);
                    self.state.select(Some(prev));
                }
            }
        }
    }

    pub fn first(&mut self) {
        if self.rendered_len == 0 {
            self.state.select(None);
        } else {
            self.state.select(Some(0));
        }
    }

    pub fn last(&mut self) {
        if self.rendered_len == 0 {
            self.state.select(None);
        } else {
            self.state.select(Some(self.rendered_len - 1));
        }
    }

    pub fn page_down(&mut self) {
        let step = (self.area.height as usize).saturating_sub(1).max(1);
        if self.rendered_len == 0 {
            return;
        }
        let next = self
            .index()
            .saturating_add(step)
            .min(self.rendered_len.saturating_sub(1));
        self.state.select(Some(next));
    }

    pub fn page_up(&mut self) {
        let step = (self.area.height as usize).saturating_sub(1).max(1);
        if self.rendered_len == 0 {
            return;
        }
        let prev = self.index().saturating_sub(step);
        self.state.select(Some(prev));
    }

    pub fn handle_key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Down => self.next(),
            KeyCode::Up => self.previous(),
            KeyCode::PageDown => self.page_down(),
            KeyCode::PageUp => self.page_up(),
            KeyCode::Home => self.first(),
            KeyCode::End => self.last(),
            _ => return false,
        }
        true
    }

    /// Handles keyboard navigation/Enter and mouse scroll/click/double-click
    /// inside the last rendered list area.
    pub fn handle_input(&mut self, input: &InputEvent) -> ListAction {
        match input {
            InputEvent::Key(key) => {
                if key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    return ListAction::Ignored;
                }
                match key.code {
                    KeyCode::Char('j') => {
                        self.next();
                        return ListAction::Changed;
                    }
                    KeyCode::Char('k') => {
                        self.previous();
                        return ListAction::Changed;
                    }
                    _ => {}
                }
                if self.handle_key(key.code) {
                    return ListAction::Changed;
                }
                if key.code == KeyCode::Enter
                    && self.rendered_len > 0
                    && let Some(index) = self.selected()
                    && index < self.rendered_len
                {
                    return ListAction::Activate(index);
                }
                ListAction::Ignored
            }
            InputEvent::Mouse(mouse) => {
                if !self.area.contains(Position::new(mouse.column, mouse.row)) {
                    return ListAction::Ignored;
                }
                match mouse.kind {
                    MouseKind::ScrollDown => {
                        self.next();
                        ListAction::Changed
                    }
                    MouseKind::ScrollUp => {
                        self.previous();
                        ListAction::Changed
                    }
                    MouseKind::Click => {
                        let Some(index) = self.row_at(mouse.column, mouse.row) else {
                            return ListAction::Ignored;
                        };
                        let was_selected = self.selected() == Some(index);
                        self.select(Some(index));
                        match self.click_activation {
                            ClickActivation::Single => ListAction::Activate(index),
                            ClickActivation::Reselect if was_selected => {
                                ListAction::Activate(index)
                            }
                            ClickActivation::Reselect | ClickActivation::Double => {
                                ListAction::Changed
                            }
                        }
                    }
                    MouseKind::DoubleClick => {
                        let Some(index) = self.row_at(mouse.column, mouse.row) else {
                            return ListAction::Ignored;
                        };
                        self.select(Some(index));
                        ListAction::Activate(index)
                    }
                    _ => ListAction::Ignored,
                }
            }
            InputEvent::Paste(_) => ListAction::Ignored,
        }
    }

    pub fn state_mut(&mut self) -> &mut ListState {
        &mut self.state
    }

    fn step(&mut self, forward: bool) {
        let Boundary::Wrap { len } = self.boundary else {
            return;
        };
        if len == 0 {
            self.state.select(None);
            return;
        }
        let current = self.index().min(len - 1);
        let next = if forward {
            (current + 1) % len
        } else {
            (current + len - 1) % len
        };
        self.state.select(Some(next));
    }
}
