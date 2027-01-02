use ratail::{InputEvent, KeyHint, Modal, ModalOutcome};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::Rect,
};

use crate::{services::Services, t, widgets::dropdown::Dropdown};

/// A two-option confirmation prompt that only yields its value after explicit confirmation.
#[derive(Debug)]
pub struct Confirmation<T> {
    prompt: Dropdown<bool>,
    value: Option<T>,
}

impl<T> Confirmation<T> {
    pub fn open(title: impl Into<String>, value: T) -> Self {
        Self::open_with_action(title, t!("common.remove"), value)
    }

    pub fn open_with_action(
        title: impl Into<String>,
        action_label: impl Into<String>,
        value: T,
    ) -> Self {
        Self {
            prompt: Dropdown::open(
                title,
                vec![
                    (t!("common.cancel").into_owned(), false),
                    (action_label.into(), true),
                ],
                0,
            ),
            value: Some(value),
        }
    }
}

impl<T> Modal<Services> for Confirmation<T> {
    type Value = T;

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> ModalOutcome<T> {
        if let InputEvent::Key(key) = input
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            match key.code {
                KeyCode::Char('y' | 'Y') => {
                    return ModalOutcome::Completed(
                        self.value.take().expect("confirmation completed twice"),
                    );
                }
                KeyCode::Char('n' | 'N') => return ModalOutcome::Cancelled,
                _ => {}
            }
        }
        match self.prompt.on_input(ctx, input) {
            ModalOutcome::Completed(true) => {
                ModalOutcome::Completed(self.value.take().expect("confirmation completed twice"))
            }
            ModalOutcome::Completed(false) => ModalOutcome::Cancelled,
            ModalOutcome::Cancelled => ModalOutcome::Cancelled,
            ModalOutcome::Handled => ModalOutcome::Handled,
            ModalOutcome::Ignored => ModalOutcome::Ignored,
        }
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, area: Rect) {
        self.prompt.render(ctx, frame, area);
    }

    fn keybindings(&self) -> Vec<KeyHint> {
        self.prompt.keybindings()
    }
}
