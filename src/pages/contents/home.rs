use crate::t;
use ratail::{InputEvent, KeyChord, KeyHint, NavAction, Page, PageEvent};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{HighlightSpacing, List, ListItem, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::app::config::simplified_path;
use crate::pages::route::ShellRoute;
use crate::services::Services;
use crate::theme::Theme;
use crate::widgets::list::{ClickActivation, ListAction, ListSelection};

const HOME_TARGETS: [ShellRoute; 4] = [
    ShellRoute::Accounts,
    ShellRoute::Instances,
    ShellRoute::Settings,
    ShellRoute::Settings,
];

fn home_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::label("↑/↓", t!("common.browse")),
        KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.open")),
        KeyHint::new(KeyChord::char('r'), t!("common.refresh")),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.return")),
    ]
}

#[derive(Debug)]
pub struct HomeContent {
    list: ListSelection,
}

impl Default for HomeContent {
    fn default() -> Self {
        let mut list =
            ListSelection::wrap(0).with_click_activation(ClickActivation::ReselectClick);
        list.set_len(HOME_TARGETS.len());
        Self { list }
    }
}

impl Page<Services, ShellRoute> for HomeContent {
    fn init(&mut self, ctx: &Services, _route: &ShellRoute) {
        ctx.accounts().load();
        ctx.instances().load();
    }

    fn render(&mut self, ctx: &Services, _route: &ShellRoute, frame: &mut Frame, area: Rect) {
        let theme = ctx.ui().theme();
        let config = ctx.config().snapshot();
        let (account, account_ready) = account_status(ctx);
        let instances = instance_count(ctx);

        let [header_area, _top_gap, summary_area] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(area);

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
            summary_row(
                "home.account",
                account,
                if account_ready {
                    theme.success
                } else {
                    theme.warning
                },
                theme,
            ),
            summary_row(
                "home.instances",
                t!("home.installed", count = instances).into_owned(),
                if instances > 0 {
                    theme.success
                } else {
                    theme.text_dim
                },
                theme,
            ),
            summary_row(
                "home.storage_root",
                simplified_path(&config.storage_root).display().to_string(),
                theme.info,
                theme,
            ),
            summary_row("home.java", java_label(&config), theme.info, theme),
        ];

        self.list.set_len(rows.len());
        self.list.set_area(summary_area, rows.len());
        let items = rows.into_iter().map(ListItem::new).collect::<Vec<ListItem>>();
        frame.render_stateful_widget(
            List::new(items)
                .highlight_style(theme.selection_style())
                .highlight_symbol("▸ ")
                .highlight_spacing(HighlightSpacing::Always),
            summary_area,
            self.list.state_mut(),
        );
    }

    fn on_input(
        &mut self,
        ctx: &Services,
        _route: &ShellRoute,
        input: InputEvent,
    ) -> PageEvent<ShellRoute> {
        match self.list.handle_input(&input) {
            ListAction::Changed => return PageEvent::Handled,
            ListAction::Activate(index) => {
                if let Some(&target) = HOME_TARGETS.get(index) {
                    return PageEvent::Navigate(NavAction::Replace(target));
                }
                return PageEvent::Handled;
            }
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
            KeyCode::Char('j') => {
                self.list.next();
                PageEvent::Handled
            }
            KeyCode::Char('k') => {
                self.list.previous();
                PageEvent::Handled
            }
            KeyCode::Char('r') => {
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

fn summary_row(key: &str, value: String, dot_color: Color, theme: Theme) -> Line<'static> {
    const WIDTH: usize = 13;
    let text = t!(key);
    let padding = WIDTH.saturating_sub(UnicodeWidthStr::width(text.as_ref()));
    Line::from(vec![
        Span::styled("● ", Style::new().fg(dot_color)),
        Span::styled(
            format!("{text}{}", " ".repeat(padding)),
            Style::new().fg(theme.text_dim),
        ),
        Span::raw(value),
    ])
}

fn account_status(ctx: &Services) -> (String, bool) {
    let snapshot = ctx.accounts().state().snapshot();
    let Some(state) = snapshot.view().data else {
        return (t!("common.loading").into_owned(), false);
    };
    let Some(selected) = state.selected else {
        return (t!("home.no_account").into_owned(), false);
    };
    state
        .accounts
        .iter()
        .find(|account| account.id == selected)
        .map(|account| (format!("{} ({})", account.name, account.authorizer_label()), true))
        .unwrap_or_else(|| (t!("home.no_account").into_owned(), false))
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
