use std::borrow::Cow;

use ratail::{HitMap, InputEvent, KeyChord, KeyHint};
use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{List, ListItem},
};
use unicode_width::UnicodeWidthStr;

use crate::services::Services;
use crate::t;
use crate::theme::Theme;
use crate::widgets::{
    list::ListSelection,
    stepper::{StepPart, Stepper},
};

pub(super) const LABEL_WIDTH: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RowHint {
    Edit,
    Input,
    Select,
    Toggle,
    Browse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PaneEvent {
    Ignored,
    Handled,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PaneAreas {
    pub(super) body: Rect,
    pub(super) full: Rect,
}

/// One settings tab. Each pane owns its rows, selection, editing and popups.
pub(super) trait SettingsPane {
    fn title(&self) -> Cow<'static, str>;

    fn init(&mut self, _ctx: &Services) {}

    fn render(&mut self, ctx: &Services, frame: &mut Frame, areas: PaneAreas, theme: Theme);

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent;

    fn hints(&self) -> Vec<KeyHint>;

    fn is_modal(&self) -> bool;

    fn status(&self, ctx: &Services, theme: Theme) -> Option<Line<'static>>;
}

pub(super) fn row_hints(row: RowHint) -> Vec<KeyHint> {
    let enter = KeyHint::new(
        KeyChord::plain(KeyCode::Enter),
        match row {
            RowHint::Edit => t!("common.edit"),
            RowHint::Input => t!("common.edit"),
            RowHint::Select => t!("common.select"),
            RowHint::Toggle => t!("common.toggle"),
            RowHint::Browse => t!("settings.pick_path"),
        },
    );
    let mut hints = vec![KeyHint::label("↑/↓", t!("common.field")), enter];
    match row {
        RowHint::Edit | RowHint::Select => {
            hints.push(KeyHint::label("←/→", t!("common.change")));
        }
        RowHint::Browse => {
            hints.push(KeyHint::new(KeyChord::char('e'), t!("settings.type_path")));
        }
        RowHint::Input | RowHint::Toggle => {}
    }
    hints.push(KeyHint::new(
        KeyChord::plain(KeyCode::Esc),
        t!("common.return"),
    ));
    hints
}

pub(super) fn edit_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.save")),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.cancel")),
    ]
}

pub(super) fn edit_status(theme: Theme) -> Line<'static> {
    Line::styled(t!("settings.edit_help"), Style::new().fg(theme.text_dim))
}

pub(super) fn error_status(error: Option<&String>, theme: Theme) -> Option<Line<'static>> {
    error.map(|error| Line::styled(error.clone(), Style::new().fg(theme.danger)))
}

pub(super) fn row(
    index: usize,
    selected: usize,
    label: &str,
    value: String,
    theme: Theme,
) -> Line<'static> {
    let style = if index == selected {
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::new()
    };
    Line::from(vec![
        Span::styled(pad_label(label), style),
        Span::raw(value),
    ])
}

pub(super) fn stepper_row(
    index: usize,
    selected: usize,
    label: &str,
    value: &str,
    theme: Theme,
) -> Line<'static> {
    let style = if index == selected {
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::new()
    };
    let mut spans = vec![Span::styled(pad_label(label), style)];
    spans.extend(Stepper::new(value, theme).spans());
    Line::from(spans)
}

pub(super) fn register_stepper<T>(
    area: Rect,
    offset: usize,
    index: usize,
    value: &str,
    theme: Theme,
    hits: &mut HitMap<T>,
    make_id: impl FnMut(StepPart) -> T,
) {
    let Some(visible_row) = index.checked_sub(offset) else {
        return;
    };
    let row_y = area
        .y
        .saturating_add(u16::try_from(visible_row).unwrap_or(u16::MAX));
    if row_y >= area.bottom() {
        return;
    }
    let origin_x = area.x.saturating_add(LABEL_WIDTH as u16);
    Stepper::new(value, theme).register_hits(origin_x, row_y, area.right(), hits, make_id);
}

pub(super) fn render_rows(
    frame: &mut Frame,
    area: Rect,
    rows: Vec<Line<'static>>,
    selected: &mut ListSelection,
    theme: Theme,
) {
    let len = rows.len();
    let items = rows
        .into_iter()
        .map(ListItem::new)
        .collect::<Vec<ListItem>>();
    let list = List::new(items).highlight_style(theme.selection_style());
    selected.set_area(area, len);
    frame.render_stateful_widget(list, area, selected.state_mut());
}

pub(super) fn row_anchor(area: Rect, offset: usize, index: usize) -> Rect {
    let visible_row = index.saturating_sub(offset);
    let row_offset = u16::try_from(visible_row).unwrap_or(u16::MAX);
    Rect {
        x: area.x + LABEL_WIDTH as u16,
        y: area
            .y
            .saturating_add(row_offset)
            .min(area.bottom().saturating_sub(1)),
        width: 1,
        height: 1,
    }
}

fn pad_label(label: &str) -> String {
    let padding = LABEL_WIDTH.saturating_sub(UnicodeWidthStr::width(label));
    format!("{label}{}", " ".repeat(padding))
}
