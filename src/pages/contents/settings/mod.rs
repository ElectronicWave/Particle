mod downloads;
mod general;
pub(crate) mod launch;
mod pane;
mod runtime;

use ratail::{HitMap, InputEvent, KeyChord, KeyHint, Page, PageEvent};
use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::Line,
    widgets::{Paragraph, Wrap},
};

use crate::pages::route::{SettingsTab, ShellRoute};
use crate::services::Services;
use crate::t;
use crate::theme::Theme;
use crate::widgets::tabs::{TabBar, TabHit, cycle_index, tab_mouse_target, tab_step};

use pane::{PaneAreas, PaneEvent, SettingsPane};

/// Hosts tab navigation only; each pane owns its own rows and interactions.
pub struct SettingsContent {
    panes: Vec<Box<dyn SettingsPane>>,
    active: usize,
    tab_hits: HitMap<TabHit>,
}

impl Default for SettingsContent {
    fn default() -> Self {
        Self {
            panes: vec![
                Box::new(general::GeneralPane::default()),
                Box::new(launch::LaunchPane::default()),
                Box::new(runtime::RuntimePane::default()),
                Box::new(downloads::DownloadsPane::default()),
            ],
            active: 0,
            tab_hits: HitMap::new(),
        }
    }
}

impl SettingsContent {
    pub fn select_tab(&mut self, ctx: &Services, tab: SettingsTab) {
        let index = (tab as usize).min(self.panes.len().saturating_sub(1));
        self.active = index;
        self.panes[self.active].init(ctx);
    }
}

impl Page<Services, ShellRoute> for SettingsContent {
    fn init(&mut self, ctx: &Services, route: &ShellRoute) {
        if let ShellRoute::Settings(Some(tab)) = *route {
            self.active = (tab as usize).min(self.panes.len().saturating_sub(1));
        }
        self.panes[self.active].init(ctx);
    }

    fn resume(&mut self, ctx: &Services, route: &ShellRoute) {
        if let ShellRoute::Settings(Some(tab)) = *route {
            self.select_tab(ctx, tab);
        }
    }

    fn render(&mut self, ctx: &Services, _route: &ShellRoute, frame: &mut Frame, area: Rect) {
        self.tab_hits.clear();
        let theme = ctx.ui().theme();
        let [tabs_area, body_area, status_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(2),
        ])
        .areas(area);

        let labels = self
            .panes
            .iter()
            .map(|pane| pane.title().into_owned())
            .collect::<Vec<String>>();
        let label_refs = labels.iter().map(String::as_str).collect::<Vec<&str>>();
        let tabs = TabBar::new(theme, &label_refs, self.active);
        tabs.register_hits(tabs_area, &mut self.tab_hits);
        frame.render_widget(tabs, tabs_area);

        let pane = &mut self.panes[self.active];
        let status = if let Some(save_error) = ctx.config().error() {
            Line::styled(
                t!("settings.save_failed", error = save_error),
                Style::new().fg(theme.danger),
            )
        } else {
            pane.status(ctx, theme)
                .unwrap_or_else(|| default_status(theme))
        };
        frame.render_widget(
            Paragraph::new(status).wrap(Wrap { trim: true }),
            status_area,
        );

        pane.render(
            ctx,
            frame,
            PaneAreas {
                body: body_area,
                full: area,
            },
            theme,
        );
    }

    fn on_input(
        &mut self,
        ctx: &Services,
        _route: &ShellRoute,
        input: InputEvent,
    ) -> PageEvent<ShellRoute> {
        let is_modal = self.panes[self.active].is_modal();
        if self.panes[self.active].on_input(ctx, input.clone()) == PaneEvent::Handled {
            return PageEvent::Handled;
        }
        if is_modal {
            return PageEvent::Ignored;
        }

        if let InputEvent::Mouse(mouse) = input {
            if let Some(target) =
                tab_mouse_target(&self.tab_hits, mouse, self.active, self.panes.len())
            {
                if target != self.active {
                    self.active = target;
                    self.panes[self.active].init(ctx);
                }
                return PageEvent::Handled;
            }
            return PageEvent::Ignored;
        }

        match input.key().and_then(tab_step) {
            Some(step) => {
                self.active = cycle_index(self.panes.len(), self.active, step);
                self.panes[self.active].init(ctx);
                PageEvent::Handled
            }
            None => PageEvent::Ignored,
        }
    }

    fn keybindings(&self, _route: &ShellRoute) -> Vec<KeyHint> {
        let pane = &self.panes[self.active];
        if pane.is_modal() {
            return pane.hints();
        }

        let mut hints = vec![KeyHint::new(
            KeyChord::plain(KeyCode::Tab),
            t!("common.switch_tab"),
        )];
        hints.extend(pane.hints());
        hints
    }
}

fn default_status(theme: Theme) -> Line<'static> {
    Line::styled(t!("settings.saved"), Style::new().fg(theme.text_dim))
}
