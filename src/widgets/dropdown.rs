use ratail::{HitMap, InputEvent, KeyChord, KeyHint, Modal, ModalOutcome, MouseKind};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::Rect,
    style::{Modifier, Style},
    widgets::{Block, BorderType, Borders, Clear, HighlightSpacing, List},
};
use unicode_width::UnicodeWidthStr;

use crate::services::Services;
use crate::t;
use crate::widgets::list::ListSelection;

const MIN_WIDTH: u16 = 16;
const HORIZONTAL_PADDING: u16 = 2;
const HIGHLIGHT_WIDTH: u16 = 2;
const VERTICAL_PADDING: u16 = 2;
const HIGHLIGHT_SYMBOL: &str = "▸ ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropdownRegion {
    Popup,
    List,
}

#[derive(Debug)]
struct DropdownCore {
    title: String,
    labels: Vec<String>,
    selection: ListSelection,
    anchor: Option<Rect>,
    hits: HitMap<DropdownRegion>,
}

impl DropdownCore {
    fn new(title: String, labels: Vec<String>, selected: usize) -> Self {
        let mut selection = ListSelection::wrap(selected);
        selection.set_len(labels.len());
        Self {
            title,
            labels,
            selection,
            anchor: None,
            hits: HitMap::new(),
        }
    }

    fn selected_index(&self) -> Option<usize> {
        if self.labels.is_empty() {
            return None;
        }
        Some(self.selection.index().min(self.labels.len() - 1))
    }

    fn on_input(&mut self, input: InputEvent) -> ModalOutcome<usize> {
        if self.labels.is_empty() {
            return ModalOutcome::Cancelled;
        }

        self.selection.set_len(self.labels.len());
        match input {
            InputEvent::Key(key) => {
                if key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    return ModalOutcome::Ignored;
                }
                match key.code {
                    KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::PageUp
                    | KeyCode::PageDown => {
                        self.selection.handle_key(key.code);
                        ModalOutcome::Handled
                    }
                    KeyCode::Char('j') => {
                        self.selection.next();
                        ModalOutcome::Handled
                    }
                    KeyCode::Char('k') => {
                        self.selection.previous();
                        ModalOutcome::Handled
                    }
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        let index = self.selection.index();
                        self.labels.remove(index);
                        ModalOutcome::Completed(index)
                    }
                    KeyCode::Esc => ModalOutcome::Cancelled,
                    _ => ModalOutcome::Handled,
                }
            }
            InputEvent::Mouse(mouse) => {
                let hit = self.hits.hit_mouse_copied(mouse);
                match (hit, mouse.kind) {
                    (None, MouseKind::Click | MouseKind::RightClick) => ModalOutcome::Cancelled,
                    (Some(_), MouseKind::ScrollDown) => {
                        self.selection.next();
                        ModalOutcome::Handled
                    }
                    (Some(_), MouseKind::ScrollUp) => {
                        self.selection.previous();
                        ModalOutcome::Handled
                    }
                    (Some(hit), MouseKind::Click | MouseKind::DoubleClick)
                        if hit.id == DropdownRegion::List =>
                    {
                        let index = self.selection.offset() + hit.row as usize;
                        if index < self.labels.len() {
                            self.selection.select(Some(index));
                            self.labels.remove(index);
                            ModalOutcome::Completed(index)
                        } else {
                            ModalOutcome::Handled
                        }
                    }
                    (Some(_), _) => ModalOutcome::Handled,
                    (None, _) => ModalOutcome::Ignored,
                }
            }
            InputEvent::Paste(_) => ModalOutcome::Ignored,
        }
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        if self.labels.is_empty() || area.is_empty() {
            return;
        }

        let theme = ctx.ui().theme();
        let anchor = self.anchor.unwrap_or_else(|| default_anchor(area));
        let popup = popup_area(area, anchor, &self.title, &self.labels);
        frame.render_widget(Clear, popup);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(theme.border_focused))
            .title(format!(" {} ", self.title))
            .title_style(Style::new().fg(theme.accent).add_modifier(Modifier::BOLD));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        self.hits.register(popup, DropdownRegion::Popup);
        if inner.is_empty() {
            return;
        }
        self.hits.register(inner, DropdownRegion::List);
        self.selection.set_area(inner, self.labels.len());

        let list = List::new(self.labels.iter().map(String::as_str))
            .style(Style::new().fg(theme.text))
            .highlight_style(theme.selection_style())
            .highlight_symbol(HIGHLIGHT_SYMBOL)
            .highlight_spacing(HighlightSpacing::Always);

        frame.render_stateful_widget(list, inner, self.selection.state_mut());
    }

    fn keybindings() -> Vec<KeyHint> {
        vec![
            KeyHint::label("↑/↓", t!("common.browse")),
            KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.select")),
            KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.cancel")),
        ]
    }
}

/// A dropdown whose options carry values, so callers handle domain results directly.
#[derive(Debug)]
pub struct Dropdown<T> {
    core: DropdownCore,
    values: Vec<T>,
}

impl<T> Dropdown<T> {
    pub fn open(title: impl Into<String>, options: Vec<(String, T)>, selected: usize) -> Self {
        let mut labels = Vec::with_capacity(options.len());
        let mut values = Vec::with_capacity(options.len());
        for (label, value) in options {
            labels.push(label);
            values.push(value);
        }
        Self {
            core: DropdownCore::new(title.into(), labels, selected),
            values,
        }
    }

    pub fn set_anchor(&mut self, anchor: Rect) {
        self.core.anchor = Some(anchor);
    }

    pub fn with_anchor(mut self, anchor: Rect) -> Self {
        self.core.anchor = Some(anchor);
        self
    }

    pub fn selected_value(&self) -> Option<&T> {
        self.core
            .selected_index()
            .and_then(|index| self.values.get(index))
    }
}

impl<T> Modal<Services> for Dropdown<T> {
    type Value = T;

    fn on_input(&mut self, _ctx: &Services, input: InputEvent) -> ModalOutcome<T> {
        match self.core.on_input(input) {
            ModalOutcome::Ignored => ModalOutcome::Ignored,
            ModalOutcome::Handled => ModalOutcome::Handled,
            ModalOutcome::Cancelled => ModalOutcome::Cancelled,
            ModalOutcome::Completed(index) => ModalOutcome::Completed(self.values.remove(index)),
        }
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, area: Rect) {
        self.core.render(ctx, frame, area);
    }

    fn keybindings(&self) -> Vec<KeyHint> {
        DropdownCore::keybindings()
    }
}

fn default_anchor(area: Rect) -> Rect {
    Rect {
        x: area.x,
        y: area.bottom().saturating_sub(2).max(area.y),
        width: 1,
        height: 1,
    }
}

fn popup_area(area: Rect, anchor: Rect, title: &str, labels: &[String]) -> Rect {
    let content_width = labels
        .iter()
        .map(|label| UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or_default()
        .max(UnicodeWidthStr::width(title));
    let desired_width = u16::try_from(content_width)
        .unwrap_or(u16::MAX)
        .saturating_add(HORIZONTAL_PADDING + HIGHLIGHT_WIDTH + 2);
    let width = desired_width.max(MIN_WIDTH).min(area.width);
    let desired_height = u16::try_from(labels.len())
        .unwrap_or(u16::MAX)
        .saturating_add(VERTICAL_PADDING);
    let height = desired_height.min(area.height);

    let max_x = area.right().saturating_sub(width);
    let x = anchor.x.clamp(area.x, max_x.max(area.x));
    let below = anchor.y.saturating_add(1).max(area.y);
    let max_y = area.bottom().saturating_sub(height).max(area.y);
    let y = if below.saturating_add(height) <= area.bottom() {
        below
    } else {
        anchor.y.saturating_sub(height).clamp(area.y, max_y)
    };

    Rect {
        x,
        y,
        width,
        height,
    }
}
