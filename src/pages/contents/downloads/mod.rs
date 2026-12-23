mod detail;
mod view;

use crate::t;
use ratail::{InputEvent, KeyChord, KeyHint, Page, PageEvent};
use ratatui::{Frame, crossterm::event::KeyCode, layout::Rect};

use crate::pages::route::ShellRoute;
use crate::services::Services;
use crate::widgets::list::{ListAction, ListSelection};

fn download_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::label("↑/↓", t!("common.browse")),
        KeyHint::new(
            KeyChord::plain(KeyCode::Enter),
            t!("downloads.cancel_or_dismiss"),
        ),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.return")),
    ]
}

#[derive(Debug, Default)]
pub struct DownloadsContent {
    list: ListSelection,
}

impl Page<Services, ShellRoute> for DownloadsContent {
    fn render(&mut self, ctx: &Services, _route: &ShellRoute, frame: &mut Frame, area: Rect) {
        view::render(self, ctx, frame, area);
    }

    fn on_input(
        &mut self,
        ctx: &Services,
        _route: &ShellRoute,
        input: InputEvent,
    ) -> PageEvent<ShellRoute> {
        match self.list.handle_input(&input) {
            ListAction::Changed => PageEvent::Handled,
            ListAction::Activate(_) => {
                let sessions = ctx.install().sessions();
                if let Some(session) = self.list.selected().and_then(|index| sessions.get(index)) {
                    if session.phase.is_active() {
                        ctx.install().cancel(session.id);
                    } else if session.phase.can_dismiss() {
                        ctx.install().dismiss(session.id);
                        self.list.select(Some(0));
                    }
                }
                PageEvent::Handled
            }
            ListAction::Ignored => PageEvent::Ignored,
        }
    }

    fn keybindings(&self, _route: &ShellRoute) -> Vec<KeyHint> {
        download_hints()
    }
}
