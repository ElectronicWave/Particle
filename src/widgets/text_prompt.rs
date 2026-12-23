use ratail::{InputEvent, KeyChord, KeyHint, Modal, ModalOutcome};
use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
};

use crate::{
    services::Services,
    t,
    widgets::text_edit::{EditEvent, TextEdit},
};

pub struct TextPrompt<T> {
    title: String,
    help: String,
    edit: TextEdit,
    value: Option<T>,
    error: Option<String>,
    validate: fn(&str) -> Result<(), String>,
}

impl<T> TextPrompt<T> {
    pub fn new(
        title: impl Into<String>,
        help: impl Into<String>,
        initial: impl Into<String>,
        value: T,
        validate: fn(&str) -> Result<(), String>,
    ) -> Self {
        Self {
            title: title.into(),
            help: help.into(),
            edit: TextEdit::new(initial.into()),
            value: Some(value),
            error: None,
            validate,
        }
    }
}

impl<T> Modal<Services> for TextPrompt<T> {
    type Value = (T, String);

    fn on_input(&mut self, _ctx: &Services, input: InputEvent) -> ModalOutcome<Self::Value> {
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
        let theme = ctx.ui().theme();
        let width = area.width.saturating_sub(4).min(64);
        let height = area.height.saturating_sub(2).min(8);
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
            .border_style(Style::new().fg(theme.border_focused));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let [input_area, help_area, error_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(inner);
        frame.render_widget(
            Paragraph::new(Line::styled(
                self.edit.cursor_display(),
                Style::new().fg(theme.text),
            )),
            input_area,
        );
        frame.render_widget(
            Paragraph::new(self.help.clone()).style(Style::new().fg(theme.text_dim)),
            help_area,
        );
        if let Some(error) = &self.error {
            frame.render_widget(
                Paragraph::new(Line::styled(error.clone(), Style::new().fg(theme.danger)))
                    .alignment(Alignment::Left),
                error_area,
            );
        }
    }

    fn keybindings(&self) -> Vec<KeyHint> {
        vec![
            KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.save")),
            KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.cancel")),
        ]
    }
}
