use crate::t;
use ratail::{InputEvent, KeyChord, KeyHint, NavAction, Page, PageEvent, SnapshotStatus};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{HighlightSpacing, List, ListItem, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::app::config::{LauncherConfig, simplified_path};
use crate::pages::route::{SettingsTab, ShellRoute};
use crate::services::Services;
use crate::theme::Theme;
use crate::widgets::list::{ClickActivation, ListAction, ListSelection};

const HOME_TARGETS: [ShellRoute; 6] = [
    ShellRoute::Accounts,
    ShellRoute::Instances,
    ShellRoute::Catalog,
    ShellRoute::Downloads,
    ShellRoute::Settings(Some(SettingsTab::General)),
    ShellRoute::Settings(Some(SettingsTab::Runtime)),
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
        let mut list = ListSelection::wrap(0).with_click_activation(ClickActivation::Reselect);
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
        let (account, account_color) = account_status(ctx, theme);
        let (instances_text, instances_color) = instances_status(ctx, theme);
        let (downloads_text, downloads_color) = downloads_status(ctx, theme);
        let catalog_text = catalog_status(ctx, &config);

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
            summary_row("home.account", account, account_color, theme),
            summary_row("home.instances", instances_text, instances_color, theme),
            summary_row("nav.catalog", catalog_text, theme.info, theme),
            summary_row("nav.downloads", downloads_text, downloads_color, theme),
            summary_row(
                "home.storage_root",
                simplified_path(&config.storage_root).display().to_string(),
                theme.info,
                theme,
            ),
            summary_row("home.java", java_label(&config), theme.info, theme),
        ];

        self.list.set_area(summary_area, rows.len());
        let items = rows
            .into_iter()
            .map(ListItem::new)
            .collect::<Vec<ListItem>>();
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
            KeyCode::Char('r' | 'R') => {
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

fn account_status(ctx: &Services, theme: Theme) -> (String, Color) {
    let snapshot = ctx.accounts().state().snapshot();
    let view = snapshot.view();
    if let Some(error) = view.error
        && view.data.is_none()
    {
        return (
            t!("common.error", error = format!("{error:#}")).into_owned(),
            theme.danger,
        );
    }
    let Some(state) = view.data else {
        return (t!("common.loading").into_owned(), theme.text_dim);
    };
    let Some(selected) = state.selected else {
        return (t!("home.no_account").into_owned(), theme.warning);
    };
    state
        .accounts
        .iter()
        .find(|account| account.id == selected)
        .map(|account| {
            let mut label = format!("{} ({})", account.name, account.authorizer_label());
            let color = if account.needs_refresh {
                label.push_str(&format!(" [{}]", t!("accounts.expired")));
                theme.warning
            } else {
                theme.success
            };
            (label, color)
        })
        .unwrap_or_else(|| (t!("home.no_account").into_owned(), theme.warning))
}

fn instances_status(ctx: &Services, theme: Theme) -> (String, Color) {
    let snapshot = ctx.instances().snapshot();
    let view = snapshot.view();
    if let Some(error) = view.error
        && view.data.is_none()
    {
        return (
            t!("common.error", error = format!("{error:#}")).into_owned(),
            theme.danger,
        );
    }
    let Some(report) = view.data else {
        if view.status == SnapshotStatus::Loading {
            return (t!("common.loading").into_owned(), theme.text_dim);
        }
        return (t!("home.installed", count = 0).into_owned(), theme.text_dim);
    };
    let installed = report.instances.len();
    let running = ctx.launch().running_sessions().len();
    let mut text = t!("home.installed", count = installed).into_owned();
    if running > 0 {
        text.push_str(&format!(" · {}", t!("home.running", count = running)));
    }
    let color = if running > 0 {
        theme.accent
    } else if installed > 0 {
        theme.success
    } else {
        theme.text_dim
    };
    (text, color)
}

fn downloads_status(ctx: &Services, theme: Theme) -> (String, Color) {
    let sessions = ctx.install().sessions();
    let active = sessions.iter().filter(|s| s.phase.is_running()).count();
    if active > 0 {
        (
            t!("home.downloads_active", count = active).into_owned(),
            theme.accent,
        )
    } else {
        (t!("home.downloads_idle").into_owned(), theme.text_dim)
    }
}

fn catalog_status(ctx: &Services, config: &LauncherConfig) -> String {
    let base = t!("home.browse_catalog").into_owned();
    if let Some(id) = &config.mirror {
        let name = ctx
            .config()
            .active_mirror()
            .map(|profile| profile.name)
            .unwrap_or_else(|| id.clone());
        return format!("{base} · {name}");
    }
    if !config.origin_overrides.is_empty() {
        return format!("{base} · {}", t!("common.custom"));
    }
    base
}

fn java_label(config: &LauncherConfig) -> String {
    if let Some(path) = &config.java_runtime_path {
        return simplified_path(path).display().to_string();
    }

    t!("common.automatic").into_owned()
}
