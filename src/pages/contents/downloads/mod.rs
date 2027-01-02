mod detail;
mod view;

use crate::t;
use ratail::{InputEvent, KeyChord, KeyHint, Modal, ModalOutcome, NavAction, Page, PageEvent};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::Rect,
};

use crate::pages::route::ShellRoute;
use crate::services::{InstallPhase, InstallSession, InstallSessionId, Services};
use crate::widgets::{
    confirm::Confirmation,
    list::{ListAction, ListSelection},
};

fn download_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::label("↑/↓", t!("common.browse")),
        KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("downloads.action")),
        KeyHint::new(KeyChord::char('r'), t!("downloads.retry")),
        KeyHint::new(KeyChord::char('d'), t!("downloads.dismiss")),
        KeyHint::new(KeyChord::char('x'), t!("downloads.clear_finished")),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.return")),
    ]
}

#[derive(Debug, Default)]
pub struct DownloadsContent {
    list: ListSelection,
    confirm_cancel: Option<Confirmation<InstallSessionId>>,
}

impl DownloadsContent {
    fn selected_session(&self, ctx: &Services) -> Option<(usize, InstallSession, usize)> {
        let sessions = ctx.install().sessions();
        if sessions.is_empty() {
            return None;
        }
        let index = self.list.index().min(sessions.len() - 1);
        Some((index, sessions[index].clone(), sessions.len()))
    }

    fn open_cancel_confirm(&mut self, session: &InstallSession) {
        let title = t!(
            "downloads.confirm_cancel",
            instance = session.instance_name.as_str()
        )
        .into_owned();
        self.confirm_cancel = Some(Confirmation::open_with_action(
            title,
            t!("downloads.cancel_action"),
            session.id,
        ));
    }

    fn dismiss_selected(&mut self, ctx: &Services) {
        let Some((index, session, len)) = self.selected_session(ctx) else {
            return;
        };
        if session.phase.can_dismiss() && ctx.install().dismiss(session.id) {
            let next_len = len.saturating_sub(1);
            if next_len == 0 {
                self.list.select(None);
            } else {
                self.list.select(Some(index.min(next_len - 1)));
            }
        }
    }

    fn activate_selected(&mut self, ctx: &Services) -> PageEvent<ShellRoute> {
        let Some((_, session, _)) = self.selected_session(ctx) else {
            return PageEvent::Handled;
        };
        match session.phase {
            InstallPhase::Done => PageEvent::Navigate(NavAction::Replace(ShellRoute::Instances)),
            InstallPhase::Preparing => {
                self.open_cancel_confirm(&session);
                PageEvent::Handled
            }
            InstallPhase::Cancelling => PageEvent::Handled,
            InstallPhase::Failed(_) | InstallPhase::Cancelled => {
                if session.spec.is_some() {
                    ctx.install().retry(session.id);
                } else {
                    self.dismiss_selected(ctx);
                }
                PageEvent::Handled
            }
        }
    }
}

impl Page<Services, ShellRoute> for DownloadsContent {
    fn render(&mut self, ctx: &Services, _route: &ShellRoute, frame: &mut Frame, area: Rect) {
        view::render(self, ctx, frame, area);
        if let Some(modal) = &mut self.confirm_cancel {
            modal.render(ctx, frame, area);
        }
    }

    fn on_input(
        &mut self,
        ctx: &Services,
        _route: &ShellRoute,
        input: InputEvent,
    ) -> PageEvent<ShellRoute> {
        if let Some(modal) = &mut self.confirm_cancel {
            return match modal.on_input(ctx, input) {
                ModalOutcome::Completed(id) => {
                    self.confirm_cancel = None;
                    ctx.install().cancel(id);
                    PageEvent::Handled
                }
                ModalOutcome::Cancelled => {
                    self.confirm_cancel = None;
                    PageEvent::Handled
                }
                ModalOutcome::Handled => PageEvent::Handled,
                ModalOutcome::Ignored => PageEvent::Ignored,
            };
        }

        match self.list.handle_input(&input) {
            ListAction::Changed => return PageEvent::Handled,
            ListAction::Activate(_) => return self.activate_selected(ctx),
            ListAction::Ignored => {}
        }

        let Some(key) = input.key() else {
            return PageEvent::Ignored;
        };
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return PageEvent::Ignored;
        }

        match key.code {
            KeyCode::Char('c') => {
                if let Some((_, session, _)) = self.selected_session(ctx)
                    && session.phase.is_active()
                {
                    self.open_cancel_confirm(&session);
                }
                PageEvent::Handled
            }
            KeyCode::Char('r') => {
                if let Some((_, session, _)) = self.selected_session(ctx)
                    && session.phase.can_retry()
                {
                    ctx.install().retry(session.id);
                }
                PageEvent::Handled
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                self.dismiss_selected(ctx);
                PageEvent::Handled
            }
            KeyCode::Char('x') => {
                ctx.install().clear_finished();
                let remaining = ctx.install().sessions().len();
                if remaining == 0 {
                    self.list.select(None);
                } else {
                    self.list.select(Some(self.list.index().min(remaining - 1)));
                }
                PageEvent::Handled
            }
            _ => PageEvent::Ignored,
        }
    }

    fn keybindings(&self, _route: &ShellRoute) -> Vec<KeyHint> {
        if let Some(modal) = &self.confirm_cancel {
            modal.keybindings()
        } else {
            download_hints()
        }
    }
}
