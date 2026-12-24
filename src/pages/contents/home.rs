use crate::t;
use ratail::{InputEvent, KeyChord, KeyHint, Page, PageEvent};
use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use crate::app::config::simplified_path;
use crate::pages::route::ShellRoute;
use crate::services::Services;

fn home_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::new(KeyChord::char('r'), t!("common.refresh")),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.return")),
    ]
}

#[derive(Debug, Default)]
pub struct HomeContent;

impl Page<Services, ShellRoute> for HomeContent {
    fn init(&mut self, ctx: &Services, _route: &ShellRoute) {
        ctx.accounts().load();
        ctx.instances().load();
    }

    fn render(&mut self, ctx: &Services, _route: &ShellRoute, frame: &mut Frame, area: Rect) {
        let theme = ctx.ui().theme();
        let config = ctx.config().snapshot();
        let account = account_label(ctx);
        let instances = instance_count(ctx);

        let [header_area, summary_area] =
            Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(area);

        frame.render_widget(
            Paragraph::new(vec![
                Line::styled(
                    t!("app.name"),
                    Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                ),
                Line::styled(
                    "─".repeat(area.width as usize),
                    Style::new().fg(theme.divider),
                ),
            ]),
            header_area,
        );

        let rows = vec![
            summary_row("home.account", account, theme),
            summary_row(
                "home.instances",
                t!("home.installed", count = instances).into_owned(),
                theme,
            ),
            summary_row(
                "home.storage_root",
                simplified_path(&config.storage_root).display().to_string(),
                theme,
            ),
            summary_row("home.java", java_label(&config), theme),
        ];
        frame.render_widget(Paragraph::new(rows).wrap(Wrap { trim: true }), summary_area);
    }

    fn on_input(
        &mut self,
        ctx: &Services,
        _route: &ShellRoute,
        input: InputEvent,
    ) -> PageEvent<ShellRoute> {
        match input {
            InputEvent::Key(key) if key == KeyChord::char('r') => {
                ctx.accounts().load();
                ctx.instances().load();
                PageEvent::Handled
            }
            _ => PageEvent::Ignored,
        }
    }

    fn keybindings(&self, _route: &ShellRoute) -> Vec<KeyHint> {
        home_hints()
    }
}

fn summary_row(key: &str, value: String, theme: crate::theme::Theme) -> Line<'static> {
    const WIDTH: usize = 13;
    let text = t!(key);
    let padding = WIDTH.saturating_sub(UnicodeWidthStr::width(text.as_ref()));
    Line::from(vec![
        Span::styled(
            format!("{text}{}", " ".repeat(padding)),
            Style::new().fg(theme.text_dim),
        ),
        Span::raw(value),
    ])
}

fn account_label(ctx: &Services) -> String {
    let snapshot = ctx.accounts().state().snapshot();
    let Some(state) = snapshot.view().data else {
        return t!("common.loading").into_owned();
    };
    let Some(selected) = state.selected else {
        return t!("home.no_account").into_owned();
    };
    state
        .accounts
        .iter()
        .find(|account| account.id == selected)
        .map(|account| format!("{} ({})", account.name, account.authorizer_label()))
        .unwrap_or_else(|| t!("home.no_account").into_owned())
}

fn instance_count(ctx: &Services) -> usize {
    let snapshot = ctx.instances().snapshot();
    snapshot
        .view()
        .data
        .map(|report| report.instances.len())
        .unwrap_or(0)
}

fn java_label(config: &crate::app::config::LauncherConfig) -> String {
    if let Some(path) = &config.java_runtime_path {
        return simplified_path(path).display().to_string();
    }

    t!("common.automatic").into_owned()
}
