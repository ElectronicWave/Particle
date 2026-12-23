use std::collections::HashMap;

use crate::{app::shell::open_path, t};
use elemental::core::minecraft::MinecraftVersion;
use elemental::launcher::{InspectReport, Instance};
use ratail::{
    InputEvent, KeyChord, KeyHint, ModalHost, MouseKind, NavAction, PageEvent, SnapshotStatus,
    WithModal,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{List, ListItem, Paragraph, Wrap},
};

use crate::drivers;
use crate::pages::content::{render_message, render_snapshot};
use crate::pages::route::ShellRoute;
use crate::services::{LaunchOutcome, Services};
use crate::theme::Theme;
use crate::widgets::{
    confirm::Confirmation,
    dropdown::Dropdown,
    list::{ListAction, ListSelection},
    text_edit::{EditEvent, TextEdit},
    text_prompt::TextPrompt,
};

mod details;
mod log_viewer;

use details::InstanceDetailsModal;
use log_viewer::LogViewerModal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstanceMenuAction {
    Launch,
    Details,
    Rename,
    Duplicate,
    OpenFolder,
    OpenLog,
    Repair,
    Remove,
    Refresh,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SortMode {
    #[default]
    Name,
    Version,
    Loader,
    LastLaunch,
}

impl SortMode {
    const fn next(self) -> Self {
        match self {
            Self::Name => Self::Version,
            Self::Version => Self::Loader,
            Self::Loader => Self::LastLaunch,
            Self::LastLaunch => Self::Name,
        }
    }

    fn label(self) -> String {
        match self {
            Self::Name => t!("instances.sort_name").into_owned(),
            Self::Version => t!("instances.sort_version").into_owned(),
            Self::Loader => t!("instances.sort_loader").into_owned(),
            Self::LastLaunch => t!("instances.sort_last_launch").into_owned(),
        }
    }
}

fn instance_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::label("↑/↓", t!("common.browse")),
        KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.launch")),
        KeyHint::new(KeyChord::char('m'), t!("instances.actions")),
        KeyHint::new(KeyChord::char('/'), t!("common.search")),
        KeyHint::new(KeyChord::char('s'), t!("instances.sort")),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.return")),
    ]
}

#[derive(Debug, Default)]
pub struct InstancesContent {
    list: ListSelection,
    list_area: Rect,
    query: String,
    search: Option<TextEdit>,
    sort: SortMode,
    action_error: Option<String>,
}

impl WithModal<Services, ShellRoute> for InstancesContent {
    fn init(
        &mut self,
        ctx: &Services,
        _route: &ShellRoute,
        _modals: &mut ModalHost<Services, Self, ShellRoute>,
    ) {
        ctx.instances().load();
    }

    fn render(&mut self, ctx: &Services, _route: &ShellRoute, frame: &mut Frame, area: Rect) {
        let theme = ctx.ui().theme();
        let [filter_area, body_area, status_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(5),
        ])
        .areas(area);
        self.render_filter(frame, filter_area, theme);

        let snapshot = ctx.instances().snapshot();
        render_snapshot(
            ctx,
            &snapshot.view(),
            t!("instances.loading").as_ref(),
            frame,
            body_area,
            |report, frame, area| self.render_report(ctx, report, frame, area, theme),
        );
        self.render_status(ctx, frame, status_area, theme);
    }

    fn on_input(
        &mut self,
        ctx: &Services,
        _route: &ShellRoute,
        modals: &mut ModalHost<Services, Self, ShellRoute>,
        input: InputEvent,
    ) -> PageEvent<ShellRoute> {
        if self.search.is_some() {
            return self.on_search_input(ctx, input);
        }
        if let InputEvent::Mouse(mouse) = input
            && mouse.kind == MouseKind::RightClick
        {
            let anchor = Rect::new(mouse.column, mouse.row, 1, 1);
            if let Some(index) = self.list.row_at(mouse.column, mouse.row) {
                self.list.select(Some(index));
                self.open_context_menu(ctx, modals, anchor);
            } else {
                let options = vec![(
                    t!("common.refresh").into_owned(),
                    InstanceMenuAction::Refresh,
                )];
                modals.open(
                    Dropdown::open(t!("nav.instances"), options, 0).with_anchor(anchor),
                    |page, ctx, modals, action| page.run_menu_action(ctx, modals, action),
                );
            }
            return PageEvent::Handled;
        }

        match self.list.handle_input(&input) {
            ListAction::Changed => return PageEvent::Handled,
            ListAction::Activate(_) => {
                if ctx.instances().snapshot().view().status == SnapshotStatus::Loading {
                    self.action_error = Some(t!("instances.operation_in_progress").into_owned());
                } else if let Some(instance) = self.selected_instance(ctx) {
                    self.action_error = None;
                    ctx.launch().launch_instance(instance);
                }
                return PageEvent::Handled;
            }
            ListAction::Ignored => {}
        }

        let Some(key) = input.key() else {
            return PageEvent::Ignored;
        };
        match key.code {
            KeyCode::Char('r') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                ctx.instances().load();
                PageEvent::Handled
            }
            KeyCode::Char('m') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.open_context_menu(ctx, modals, self.menu_anchor());
                PageEvent::Handled
            }
            KeyCode::Char('/') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.search = Some(TextEdit::new(self.query.clone()));
                PageEvent::Handled
            }
            KeyCode::Char('s') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.sort = self.sort.next();
                self.list.select(Some(0));
                self.action_error = None;
                PageEvent::Handled
            }
            KeyCode::Esc if !self.query.is_empty() => {
                self.query.clear();
                self.list.select(Some(0));
                PageEvent::Handled
            }
            KeyCode::Char('d') | KeyCode::Delete
                if !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    self.request_remove(ctx, modals, instance_name);
                }
                PageEvent::Handled
            }
            _ => PageEvent::Ignored,
        }
    }

    fn keybindings(&self, _route: &ShellRoute) -> Vec<KeyHint> {
        if self.search.is_some() {
            vec![
                KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.search")),
                KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.cancel")),
            ]
        } else {
            instance_hints()
        }
    }
}

impl InstancesContent {
    fn on_search_input(&mut self, _ctx: &Services, input: InputEvent) -> PageEvent<ShellRoute> {
        let Some(search) = self.search.as_mut() else {
            return PageEvent::Ignored;
        };
        match search.handle_input(&input) {
            EditEvent::Changed => {
                self.query = search.input().to_owned();
                self.list.select(Some(0));
                PageEvent::Handled
            }
            EditEvent::Submit => {
                self.search = None;
                PageEvent::Handled
            }
            EditEvent::Cancel => {
                self.search = None;
                self.query.clear();
                self.list.select(Some(0));
                PageEvent::Handled
            }
            EditEvent::Unhandled => PageEvent::Ignored,
        }
    }

    fn render_filter(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        let (text, style) = if let Some(search) = &self.search {
            (
                format!(
                    "{} {}",
                    t!("instances.search_label"),
                    search.cursor_display()
                ),
                Style::new().fg(theme.accent),
            )
        } else if !self.query.is_empty() {
            (
                t!("instances.search_active", filter = self.query.as_str()).into_owned(),
                Style::new().fg(theme.accent),
            )
        } else {
            (
                t!("instances.search_hint").into_owned(),
                Style::new().fg(theme.text_dim),
            )
        };
        let line = Line::from(vec![
            Span::styled(text, style),
            Span::styled(
                format!("  |  {} {}", t!("instances.sort_label"), self.sort.label()),
                Style::new().fg(theme.text_dim),
            ),
        ]);
        frame.render_widget(Paragraph::new(line), area);
    }

    fn render_status(&mut self, ctx: &Services, frame: &mut Frame, area: Rect, theme: Theme) {
        if let Some(error) = self.action_error.clone() {
            frame.render_widget(
                Paragraph::new(Line::styled(error, Style::new().fg(theme.danger))),
                Rect { height: 1, ..area },
            );
            if area.height > 1 {
                render_launch_status(
                    ctx,
                    frame,
                    Rect {
                        y: area.y.saturating_add(1),
                        height: area.height.saturating_sub(1),
                        ..area
                    },
                    theme,
                );
            }
        } else {
            render_launch_status(ctx, frame, area, theme);
        }
    }

    fn menu_anchor(&self) -> Rect {
        let row = self.list.index().saturating_sub(self.list.offset());
        let index = u16::try_from(row).unwrap_or(u16::MAX);
        let y = self
            .list_area
            .y
            .saturating_add(index)
            .min(self.list_area.bottom().saturating_sub(1));
        Rect {
            x: self.list_area.x,
            y,
            width: 1,
            height: 1,
        }
    }

    fn render_report(
        &mut self,
        ctx: &Services,
        report: &InspectReport,
        frame: &mut Frame,
        area: Rect,
        theme: Theme,
    ) {
        let (list_area, failures_area) = if report.failures.is_empty() {
            (area, None)
        } else {
            let visible = report.failures.len().min(4);
            let height = visible as u16 + 1;
            let [list_area, failures_area] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(height)]).areas(area);
            (list_area, Some(failures_area))
        };

        let instances = self.visible_instances(ctx, &report.instances);
        self.render_instances(instances, frame, list_area, theme);
        if let Some(failures_area) = failures_area {
            render_failures(report, frame, failures_area, theme);
        }
    }

    fn render_instances(
        &mut self,
        instances: Vec<&Instance>,
        frame: &mut Frame,
        area: Rect,
        theme: Theme,
    ) {
        self.list_area = area;
        if instances.is_empty() {
            self.list.clear_area();
            render_message(frame, area, t!("instances.empty").as_ref());
            return;
        }

        let instance_count = instances.len();
        let items = instances
            .into_iter()
            .map(|instance| {
                let version = instance
                    .driver
                    .game_version
                    .as_ref()
                    .map(|version| version.to_string())
                    .unwrap_or_else(|| t!("common.unknown_version").into_owned());
                let driver_name = drivers::display_name(instance.driver.driver);
                let line = Line::from(vec![
                    Span::styled(
                        instance.instance_name.clone(),
                        Style::new().add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("  {driver_name} {version}"),
                        Style::new().fg(theme.text_dim),
                    ),
                ]);
                ListItem::new(line)
            })
            .collect::<Vec<ListItem>>();
        let list = List::new(items).highlight_style(theme.selection_style());

        self.list.set_area(area, instance_count);
        frame.render_stateful_widget(list, area, self.list.state_mut());
    }

    fn selected_instance(&self, ctx: &Services) -> Option<String> {
        self.selected_instance_data(ctx)
            .map(|instance| instance.instance_name)
    }

    fn selected_instance_data(&self, ctx: &Services) -> Option<Instance> {
        let snapshot = ctx.instances().snapshot();
        let report = snapshot.view().data?;
        let selected = self.list.selected()?;
        self.visible_instances(ctx, &report.instances)
            .get(selected)
            .map(|instance| (*instance).clone())
    }

    fn visible_instances<'a>(
        &self,
        ctx: &Services,
        instances: &'a [Instance],
    ) -> Vec<&'a Instance> {
        let query = self.query.trim().to_lowercase();
        let mut visible = instances
            .iter()
            .filter(|instance| {
                if query.is_empty() {
                    return true;
                }
                let version = instance
                    .driver
                    .game_version
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let loader = drivers::display_name(instance.driver.driver);
                instance.instance_name.to_lowercase().contains(&query)
                    || version.to_lowercase().contains(&query)
                    || loader.to_lowercase().contains(&query)
            })
            .collect::<Vec<&Instance>>();

        let last_launch = if self.sort == SortMode::LastLaunch {
            let mut latest = HashMap::<String, u128>::new();
            for entry in ctx.launch().history() {
                latest
                    .entry(entry.instance_name)
                    .and_modify(|time| *time = (*time).max(entry.started_at_millis))
                    .or_insert(entry.started_at_millis);
            }
            Some(latest)
        } else {
            None
        };

        visible.sort_by(|left, right| {
            let ordering = match self.sort {
                SortMode::Name => left.instance_name.cmp(&right.instance_name),
                SortMode::Version => {
                    let left_key = left
                        .driver
                        .game_version
                        .as_ref()
                        .and_then(|version| MinecraftVersion::parse_id(version).ok())
                        .map(|version| version.key());
                    let right_key = right
                        .driver
                        .game_version
                        .as_ref()
                        .and_then(|version| MinecraftVersion::parse_id(version).ok())
                        .map(|version| version.key());
                    match (left_key, right_key) {
                        (Some(left_key), Some(right_key)) => left_key.cmp(&right_key),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    }
                }
                SortMode::Loader => drivers::display_name(left.driver.driver)
                    .cmp(&drivers::display_name(right.driver.driver)),
                SortMode::LastLaunch => {
                    let latest = last_launch.as_ref().expect("last launch map missing");
                    latest
                        .get(&right.instance_name)
                        .copied()
                        .unwrap_or_default()
                        .cmp(&latest.get(&left.instance_name).copied().unwrap_or_default())
                }
            };
            ordering.then_with(|| left.instance_name.cmp(&right.instance_name))
        });
        visible
    }

    fn open_context_menu(
        &mut self,
        ctx: &Services,
        modals: &mut ModalHost<Services, Self, ShellRoute>,
        anchor: Rect,
    ) {
        let selected = self.selected_instance(ctx);
        let title = selected
            .clone()
            .unwrap_or_else(|| t!("nav.instances").into_owned());
        let options = if selected.is_some() {
            vec![
                (t!("common.launch").into_owned(), InstanceMenuAction::Launch),
                (
                    t!("instances.details").into_owned(),
                    InstanceMenuAction::Details,
                ),
                (
                    t!("instances.rename").into_owned(),
                    InstanceMenuAction::Rename,
                ),
                (
                    t!("instances.duplicate").into_owned(),
                    InstanceMenuAction::Duplicate,
                ),
                (
                    t!("common.open_folder").into_owned(),
                    InstanceMenuAction::OpenFolder,
                ),
                (
                    t!("instances.open_log").into_owned(),
                    InstanceMenuAction::OpenLog,
                ),
                (
                    t!("instances.repair").into_owned(),
                    InstanceMenuAction::Repair,
                ),
                (t!("common.remove").into_owned(), InstanceMenuAction::Remove),
                (
                    t!("common.refresh").into_owned(),
                    InstanceMenuAction::Refresh,
                ),
            ]
        } else {
            vec![(
                t!("common.refresh").into_owned(),
                InstanceMenuAction::Refresh,
            )]
        };
        modals.open(
            Dropdown::open(title, options, 0).with_anchor(anchor),
            |page, ctx, modals, action| page.run_menu_action(ctx, modals, action),
        );
    }

    fn run_menu_action(
        &mut self,
        ctx: &Services,
        modals: &mut ModalHost<Services, Self, ShellRoute>,
        action: InstanceMenuAction,
    ) -> PageEvent<ShellRoute> {
        self.action_error = None;
        match action {
            InstanceMenuAction::Launch => {
                if ctx.instances().snapshot().view().status == SnapshotStatus::Loading {
                    self.action_error = Some(t!("instances.operation_in_progress").into_owned());
                } else if let Some(instance) = self.selected_instance(ctx) {
                    self.action_error = None;
                    ctx.launch().launch_instance(instance);
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Details => {
                if let Some(instance) = self.selected_instance_data(ctx) {
                    modals.open(
                        InstanceDetailsModal::open(ctx, instance),
                        |_page, _ctx, _modals, ()| {},
                    );
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Rename => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    if self.reject_if_running(ctx, &instance_name) {
                        return PageEvent::Handled;
                    }
                    let title = t!("instances.rename_title").into_owned();
                    let help = t!("instances.rename_help").into_owned();
                    modals.open(
                        TextPrompt::new(
                            title,
                            help,
                            instance_name.clone(),
                            instance_name,
                            validate_instance_name,
                        ),
                        |page, ctx, _modals, (current, next)| {
                            page.action_error = None;
                            if !ctx.instances().rename(current, next) {
                                page.action_error =
                                    Some(t!("instances.operation_in_progress").into_owned());
                            }
                        },
                    );
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Duplicate => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    if self.reject_if_running(ctx, &instance_name) {
                        return PageEvent::Handled;
                    }
                    let title = t!("instances.duplicate_title").into_owned();
                    let help = t!("instances.duplicate_help").into_owned();
                    let initial = format!("{instance_name}-copy");
                    modals.open(
                        TextPrompt::new(
                            title,
                            help,
                            initial,
                            instance_name,
                            validate_instance_name,
                        ),
                        |page, ctx, _modals, (source, target)| {
                            page.action_error = None;
                            if !ctx.instances().duplicate(source, target) {
                                page.action_error =
                                    Some(t!("instances.operation_in_progress").into_owned());
                            }
                        },
                    );
                }
                PageEvent::Handled
            }
            InstanceMenuAction::OpenFolder => {
                if let Some(instance) = self.selected_instance_data(ctx)
                    && let Err(error) = open_path(&instance.instance_root)
                {
                    self.action_error = Some(error);
                }
                PageEvent::Handled
            }
            InstanceMenuAction::OpenLog => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    let running = ctx.launch().is_running(&instance_name);
                    let active_log = ctx.launch().snapshot().view().data.and_then(|outcome| {
                        match outcome.as_ref() {
                            LaunchOutcome::Started(report)
                                if report.instance_name == instance_name =>
                            {
                                Some(report.log_path.clone())
                            }
                            _ => None,
                        }
                    });
                    match ctx.launch().logs(&instance_name) {
                        Ok(logs) if !logs.is_empty() => {
                            modals.open(
                                LogViewerModal::open(
                                    instance_name,
                                    logs,
                                    active_log.as_deref(),
                                    running,
                                ),
                                |_page, _ctx, _modals, ()| {},
                            );
                        }
                        Ok(_) => {
                            self.action_error =
                                Some(t!("instances.no_log", instance = instance_name).into_owned());
                        }
                        Err(error) => {
                            self.action_error = Some(
                                t!("instances.log_list_failed", error = format!("{error:#}"))
                                    .into_owned(),
                            );
                        }
                    }
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Repair => {
                let mut event = PageEvent::Handled;
                if let Some(instance) = self.selected_instance_data(ctx) {
                    if self.reject_if_running(ctx, &instance.instance_name) {
                        return PageEvent::Handled;
                    }
                    match instance.driver.game_version {
                        Some(game_version) => {
                            let loader_version = instance.driver.driver_version.map(Into::into);
                            ctx.install().start(
                                instance.instance_name,
                                instance.driver.driver,
                                game_version,
                                loader_version,
                            );
                            event = PageEvent::Navigate(NavAction::Replace(ShellRoute::Downloads));
                        }
                        None => {
                            self.action_error =
                                Some(t!("instances.repair_unknown_version").into_owned());
                        }
                    }
                }
                event
            }
            InstanceMenuAction::Remove => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    self.request_remove(ctx, modals, instance_name);
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Refresh => {
                ctx.instances().load();
                PageEvent::Handled
            }
        }
    }

    fn request_remove(
        &mut self,
        ctx: &Services,
        modals: &mut ModalHost<Services, Self, ShellRoute>,
        instance_name: String,
    ) {
        if self.reject_if_running(ctx, &instance_name) {
            return;
        }
        let title = t!("instances.confirm_remove", instance = instance_name.clone()).into_owned();
        modals.open(
            Confirmation::open(title, instance_name),
            |page, ctx, _modals, name| {
                if !ctx.instances().remove(name) {
                    page.action_error = Some(t!("instances.operation_in_progress").into_owned());
                }
            },
        );
    }

    fn reject_if_running(&mut self, ctx: &Services, instance_name: &str) -> bool {
        if ctx.instances().snapshot().view().status == SnapshotStatus::Loading {
            self.action_error = Some(t!("instances.operation_in_progress").into_owned());
            true
        } else if ctx.launch().is_running(instance_name)
            || ctx.install().is_instance_busy(instance_name)
        {
            self.action_error =
                Some(t!("instances.stop_before_change", instance = instance_name).into_owned());
            true
        } else {
            false
        }
    }
}

fn validate_instance_name(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.contains(['/', '\\'])
        || value.chars().any(|character| {
            character.is_control() || matches!(character, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        })
    {
        Err(t!("instances.invalid_name").into_owned())
    } else {
        Ok(())
    }
}

fn render_failures(report: &InspectReport, frame: &mut Frame, area: Rect, theme: Theme) {
    let mut lines = vec![Line::styled(
        t!("instances.failures", count = report.failures.len()),
        Style::new().fg(theme.warning),
    )];
    let visible = report.failures.len().min(4);
    for failure in &report.failures[..visible] {
        lines.push(Line::styled(
            t!(
                "instances.failure",
                instance = failure.instance_name.as_str(),
                path = failure.path.display().to_string(),
                error = failure.error.to_string()
            ),
            Style::new().fg(theme.danger),
        ));
    }
    if report.failures.len() > visible {
        lines.push(Line::styled(
            t!(
                "instances.failures_more",
                count = report.failures.len() - visible
            ),
            Style::new().fg(theme.text_dim),
        ));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

fn render_launch_status(ctx: &Services, frame: &mut Frame, area: Rect, theme: Theme) {
    let snapshot = ctx.launch().snapshot();
    let view = snapshot.view();
    let lines = if let Some(error) = view.error {
        vec![
            Line::styled(
                t!("instances.failed", error = format!("{error:#}")),
                Style::new().fg(theme.danger),
            ),
            Line::styled(
                launch_error_hint(&format!("{error:#}")),
                Style::new().fg(theme.warning),
            ),
        ]
    } else if view.status == SnapshotStatus::Loading {
        let line = match view.data.map(|outcome| outcome.as_ref()) {
            Some(LaunchOutcome::Started(report)) => t!(
                "instances.launching_last",
                instance = report.instance_name.as_str()
            ),
            _ => t!("instances.launching"),
        };
        vec![Line::styled(line, Style::new().fg(theme.accent))]
    } else {
        match view.data.map(|outcome| outcome.as_ref()) {
            Some(LaunchOutcome::Started(report)) => {
                let mut lines = vec![
                    Line::styled(
                        t!(
                            "instances.launched",
                            instance = report.instance_name.as_str(),
                            executable = report.executable.display()
                        ),
                        Style::new().fg(theme.success),
                    ),
                    Line::styled(
                        t!("instances.log", path = report.log_path.display()),
                        Style::new().fg(theme.text_dim),
                    ),
                ];
                if let Some(error) = ctx.launch().history_error() {
                    lines.push(Line::styled(
                        t!("instances.history_failed", error = error),
                        Style::new().fg(theme.warning),
                    ));
                }
                if let Some(completion) = ctx
                    .launch()
                    .completion()
                    .filter(|completion| completion.log_path == report.log_path)
                {
                    lines.push(Line::styled(
                        t!(
                            "instances.process_exited",
                            status = completion.status,
                            duration = format_duration(completion.duration_millis)
                        ),
                        Style::new().fg(theme.text_dim),
                    ));
                }
                lines
            }
            Some(LaunchOutcome::NoAccount) => vec![Line::styled(
                t!("instances.no_account"),
                Style::new().fg(theme.warning),
            )],
            Some(LaunchOutcome::EulaNotAccepted) => vec![Line::styled(
                t!("compliance.eula_required"),
                Style::new().fg(theme.warning),
            )],
            Some(LaunchOutcome::AlreadyRunning(instance)) => vec![Line::styled(
                t!("instances.already_running", instance = instance.as_str()),
                Style::new().fg(theme.warning),
            )],
            Some(LaunchOutcome::Busy(instance)) => vec![Line::styled(
                t!("instances.busy", instance = instance.as_str()),
                Style::new().fg(theme.warning),
            )],
            Some(LaunchOutcome::InstanceNotFound(instance)) => vec![Line::styled(
                t!("instances.not_found", instance = instance.as_str()),
                Style::new().fg(theme.danger),
            )],
            None if view.status == SnapshotStatus::Cancelled => vec![Line::styled(
                t!("instances.cancelled"),
                Style::new().fg(theme.text_dim),
            )],
            None => vec![Line::styled(
                t!("instances.hint"),
                Style::new().fg(theme.text_dim),
            )],
        }
    };

    frame.render_widget(Paragraph::new(lines), area);
}

fn format_duration(duration_millis: u128) -> String {
    if duration_millis < 1_000 {
        format!("{duration_millis} ms")
    } else {
        format!("{:.1} s", duration_millis as f64 / 1_000.0)
    }
}

fn launch_error_hint(error: &str) -> String {
    let error = error.to_lowercase();
    if error.contains("java") || error.contains("runtime") || error.contains("jvm") {
        t!("diagnostics.java").into_owned()
    } else if error.contains("auth")
        || error.contains("token")
        || error.contains("credential")
        || error.contains("account")
    {
        t!("diagnostics.authentication").into_owned()
    } else if error.contains("not found")
        || error.contains("missing")
        || error.contains("no such file")
    {
        t!("diagnostics.missing_file").into_owned()
    } else if error.contains("fabric")
        || error.contains("forge")
        || error.contains("quilt")
        || error.contains("loader")
    {
        t!("diagnostics.loader").into_owned()
    } else {
        t!("diagnostics.generic").into_owned()
    }
}
