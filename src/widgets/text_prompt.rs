use ratail::{HitMap, InputEvent, KeyChord, KeyHint, Modal, ModalOutcome, MouseKind};
use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap},
};

use crate::{
    services::Services,
    t,
    widgets::text_edit::{EditEvent, TextEdit},
};

pub struct TextPrompt<T> {
    title: String,
    edit: TextEdit,
    value: Option<T>,
    error: Option<String>,
    validate: fn(&str) -> Result<(), String>,
    hits: HitMap<()>,
}

impl<T> TextPrompt<T> {
    pub fn new(
        title: impl Into<String>,
        _help: impl Into<String>,
        initial: impl Into<String>,
        value: T,
        validate: fn(&str) -> Result<(), String>,
    ) -> Self {
        Self {
            title: title.into(),
            edit: TextEdit::new(initial.into()),
            value: Some(value),
            error: None,
            validate,
            hits: HitMap::new(),
        }
    }
}

impl<T> Modal<Services> for TextPrompt<T> {
    type Value = (T, String);

    fn on_input(&mut self, _ctx: &Services, input: InputEvent) -> ModalOutcome<Self::Value> {
        if let InputEvent::Mouse(mouse) = input {
            return match (self.hits.hit_mouse_copied(mouse), mouse.kind) {
                (None, MouseKind::Click | MouseKind::RightClick) => ModalOutcome::Cancelled,
                _ => ModalOutcome::Handled,
            };
        }

        match self.edit.handle_input(&input) {
            EditEvent::Submit => {
                let value = self.edit.input().trim();
                match (self.validate)(value) {
                    Ok(()) => ModalOutcome::Completed((
                        self.value.take().expect("text prompt completed twice"),
                        value.to_owned(),
                    )),
                    Err(error) => {
                        self.error = Some(error);
                        ModalOutcome::Handled
                    }
                }
            }
            EditEvent::Cancel => ModalOutcome::Cancelled,
            EditEvent::Changed => {
                self.error = None;
                ModalOutcome::Handled
            }
            EditEvent::Unhandled => ModalOutcome::Ignored,
        }
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        let theme = ctx.ui().theme();
        let width = area.width.saturating_sub(4).min(64);
        let height = if self.error.is_some() { 7 } else { 5 }.min(area.height.saturating_sub(2));
        let popup = Rect::new(
            area.x + area.width.saturating_sub(width) / 2,
            area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, popup);
        let block = Block::default()
            .title(format!(" {} ", self.title))
            .title_style(Style::new().fg(theme.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(theme.border_focused))
            .padding(Padding::new(2, 2, 1, 1));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        self.hits.register(popup, ());
        if inner.is_empty() {
            return;
        }
        if let Some(error) = &self.error {
            let [input_area, _gap, error_area] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .areas(inner);
            render_input(frame, input_area, &self.edit, theme);
            frame.render_widget(
                Paragraph::new(Line::styled(error.clone(), Style::new().fg(theme.danger)))
                    .alignment(Alignment::Left)
                    .wrap(Wrap { trim: true }),
                error_area,
            );
        } else {
            render_input(frame, inner, &self.edit, theme);
        }
    }

    fn keybindings(&self) -> Vec<KeyHint> {
        vec![
            KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.save")),
            KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.cancel")),
        ]
    }
}

fn render_input(frame: &mut Frame, area: Rect, edit: &TextEdit, theme: crate::theme::Theme) {
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("› ", Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)),
            Span::styled(edit.cursor_display(), Style::new().fg(theme.text)),
        ])),
        area,
    );
}
