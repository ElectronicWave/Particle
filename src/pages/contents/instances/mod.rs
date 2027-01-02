use std::{fs, path::PathBuf};

use crate::{
    app::{config::validate_instance_name as validate_name, shell::open_path},
    t,
};
use elemental::{
    core::minecraft::MinecraftVersion,
    launcher::{InspectReport, Instance},
};
use ratail::{
    InputEvent, KeyChord, KeyHint, ModalHost, MouseKind, NavAction, PageEvent, WithModal,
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
use crate::services::{LaunchPhase, LaunchSessionInfo, Services};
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
mod processes;
mod settings;

use details::InstanceDetailsModal;
use log_viewer::LogViewerModal;
use processes::{ProcessModalOutcome, RunningProcessesModal};
use settings::InstanceSettingsModal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstanceMenuAction {
    Launch,
    LaunchWithAccount,
    Processes,
    StopAll,
    Settings,
    Details,
    Rename,
    Duplicate,
    OpenFolder,
    OpenModsFolder,
    OpenLog,
    Repair,
    Remove,
    RemoveCorrupted,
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
        KeyHint::new(KeyChord::char('p'), t!("instances.processes")),
        KeyHint::new(KeyChord::char('c'), t!("instances.settings")),
        KeyHint::new(KeyChord::char('l'), t!("instances.open_log")),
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
                let mut options = vec![(
                    t!("common.refresh").into_owned(),
                    InstanceMenuAction::Refresh,
                )];
                if self.has_failures(ctx) {
                    options.push((
                        t!("instances.remove_corrupted").into_owned(),
                        InstanceMenuAction::RemoveCorrupted,
                    ));
                }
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
                self.launch_selected(ctx);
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
            KeyCode::Char('r') => {
                self.action_error = None;
                ctx.instances().clear_mutation_error();
                ctx.instances().refresh();
                PageEvent::Handled
            }
            KeyCode::Char('m') => {
                self.open_context_menu(ctx, modals, self.menu_anchor());
                PageEvent::Handled
            }
            KeyCode::Char('p') => self.run_menu_action(ctx, modals, InstanceMenuAction::Processes),
            KeyCode::Char('c') => self.run_menu_action(ctx, modals, InstanceMenuAction::Settings),
            KeyCode::Char('l') => self.run_menu_action(ctx, modals, InstanceMenuAction::OpenLog),
            KeyCode::Char('/') => {
                self.search = Some(TextEdit::new(self.query.clone()));
                PageEvent::Handled
            }
            KeyCode::Char('s') => {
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
            KeyCode::Char('d') | KeyCode::Delete => {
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
    fn launch_selected(&mut self, ctx: &Services) {
        if let Some(instance) = self.selected_instance(ctx) {
            self.action_error = None;
            ctx.instances().clear_mutation_error();
            ctx.launch().launch_instance(instance);
        }
    }

    fn has_failures(&self, ctx: &Services) -> bool {
        ctx.instances()
            .snapshot()
            .view()
            .data
            .is_some_and(|report| !report.failures.is_empty())
    }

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
            EditEvent::Moved => PageEvent::Handled,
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
        let mut spans = Vec::new();
        if let Some(search) = &self.search {
            spans.push(Span::styled(
                format!("/ {}", search.cursor_display()),
                Style::new().fg(theme.accent),
            ));
            spans.push(Span::styled("  ·  ", Style::new().fg(theme.divider)));
        } else if !self.query.is_empty() {
            spans.push(Span::styled(
                format!("/ {}", self.query),
                Style::new().fg(theme.accent),
            ));
            spans.push(Span::styled("  ·  ", Style::new().fg(theme.divider)));
        }
        spans.push(Span::styled(
            format!("{} {}", t!("instances.sort_label"), self.sort.label()),
            Style::new().fg(theme.text_dim),
        ));
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn render_status(&mut self, ctx: &Services, frame: &mut Frame, area: Rect, theme: Theme) {
        let selected_name = self.selected_instance(ctx);
        let error = self
            .action_error
            .clone()
            .or_else(|| ctx.instances().mutation_error());

        if let Some(error) = error {
            let [err_area, launch_area] =
                Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(area);
            frame.render_widget(
                Paragraph::new(Line::styled(error, Style::new().fg(theme.danger)))
                    .wrap(Wrap { trim: true }),
                err_area,
            );
            render_launch_status(ctx, selected_name.as_deref(), frame, launch_area, theme);
        } else {
            render_launch_status(ctx, selected_name.as_deref(), frame, area, theme);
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
        let has_any = !report.instances.is_empty();
        self.render_instances(ctx, instances, has_any, frame, list_area, theme);
        if let Some(failures_area) = failures_area {
            render_failures(report, frame, failures_area, theme);
        }
    }

    fn render_instances(
        &mut self,
        ctx: &Services,
        instances: Vec<&Instance>,
        has_any: bool,
        frame: &mut Frame,
        area: Rect,
        theme: Theme,
    ) {
        self.list_area = area;
        if instances.is_empty() {
            self.list.clear_area();
            let message = if has_any && !self.query.trim().is_empty() {
                t!("common.no_matches")
            } else {
                t!("instances.empty")
            };
            render_message(frame, area, message.as_ref());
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
                let meta = match &instance.driver.driver_version {
                    Some(loader_ver) => format!("  {driver_name} {version} ({loader_ver})"),
                    None => format!("  {driver_name} {version}"),
                };
                let mut spans = vec![
                    Span::styled(
                        instance.instance_name.clone(),
                        Style::new().add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(meta, Style::new().fg(theme.text_dim)),
                ];
                let running = ctx.launch().running_count(&instance.instance_name);
                if running > 0 {
                    spans.push(Span::styled(
                        format!("  [{}]", t!("home.running", count = running)),
                        Style::new().fg(theme.success).add_modifier(Modifier::BOLD),
                    ));
                }
                if ctx.install().is_installing(&instance.instance_name) {
                    spans.push(Span::styled(
                        format!("  [{}]", t!("downloads.installing")),
                        Style::new().fg(theme.accent),
                    ));
                }
                ListItem::new(Line::from(spans))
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
            Some(ctx.launch().last_launches())
        } else {
            None
        };

        visible.sort_unstable_by(|left, right| {
            let ordering = match self.sort {
                SortMode::Name => left
                    .instance_name
                    .to_lowercase()
                    .cmp(&right.instance_name.to_lowercase())
                    .then_with(|| left.instance_name.cmp(&right.instance_name)),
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
                    // Newest version first, matching Catalog.
                    right_key.cmp(&left_key)
                }
                SortMode::Loader => drivers::display_name(left.driver.driver)
                    .cmp(&drivers::display_name(right.driver.driver)),
                SortMode::LastLaunch => {
                    let latest = last_launch.as_ref().expect("last launch map missing");
                    latest
                        .get(&right.instance_name)
                        .cmp(&latest.get(&left.instance_name))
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
        let mut options = if let Some(name) = &selected {
            let running = ctx.launch().running_count(name);
            let proc_label = if running > 0 {
                format!("{} ({running})", t!("instances.processes"))
            } else {
                t!("instances.processes").into_owned()
            };
            let mut items = vec![
                (t!("common.launch").into_owned(), InstanceMenuAction::Launch),
                (
                    t!("instances.launch_with_account").into_owned(),
                    InstanceMenuAction::LaunchWithAccount,
                ),
                (proc_label, InstanceMenuAction::Processes),
            ];
            if running > 0 {
                items.push((
                    format!("{} ({running})", t!("instances.stop_process")),
                    InstanceMenuAction::StopAll,
                ));
            }
            items.extend([
                (
                    t!("instances.settings").into_owned(),
                    InstanceMenuAction::Settings,
                ),
                (
                    t!("instances.details").into_owned(),
                    InstanceMenuAction::Details,
                ),
                (
                    t!("instances.open_log").into_owned(),
                    InstanceMenuAction::OpenLog,
                ),
                (
                    t!("common.open_folder").into_owned(),
                    InstanceMenuAction::OpenFolder,
                ),
                (
                    t!("instances.open_mods_folder").into_owned(),
                    InstanceMenuAction::OpenModsFolder,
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
                    t!("instances.repair").into_owned(),
                    InstanceMenuAction::Repair,
                ),
                (t!("common.remove").into_owned(), InstanceMenuAction::Remove),
                (
                    t!("common.refresh").into_owned(),
                    InstanceMenuAction::Refresh,
                ),
            ]);
            items
        } else {
            vec![(
                t!("common.refresh").into_owned(),
                InstanceMenuAction::Refresh,
            )]
        };
        if self.has_failures(ctx) {
            options.push((
                t!("instances.remove_corrupted").into_owned(),
                InstanceMenuAction::RemoveCorrupted,
            ));
        }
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
                self.launch_selected(ctx);
                PageEvent::Handled
            }
            InstanceMenuAction::LaunchWithAccount => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    let accounts: Vec<_> = ctx
                        .accounts()
                        .state()
                        .snapshot()
                        .view()
                        .data
                        .map(|state| {
                            state
                                .accounts
                                .iter()
                                .map(|acc| {
                                    (format!("{} ({})", acc.name, acc.authorizer_label()), acc.id)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if accounts.is_empty() {
                        self.action_error = Some(t!("instances.no_account").into_owned());
                    } else {
                        let title = t!("instances.launch_with_account").into_owned();
                        modals.open(
                            Dropdown::open(title, accounts, 0),
                            move |page, ctx, _modals, account_id| {
                                page.action_error = None;
                                ctx.launch()
                                    .launch_instance_with_account(instance_name, Some(account_id));
                            },
                        );
                    }
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Processes => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    modals.open(
                        RunningProcessesModal::open(instance_name),
                        |_page, ctx, modals, outcome| {
                            if let ProcessModalOutcome::OpenLog {
                                instance_name,
                                log_path,
                            } = outcome
                            {
                                modals.open(
                                    LogViewerModal::open(ctx, instance_name, Some(log_path)),
                                    |_page, _ctx, _modals, ()| {},
                                );
                            }
                        },
                    );
                }
                PageEvent::Handled
            }
            InstanceMenuAction::StopAll => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    ctx.launch().stop_instance(&instance_name);
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Settings => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    modals.open(
                        InstanceSettingsModal::open(ctx, instance_name),
                        |_page, _ctx, _modals, ()| {},
                    );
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
            InstanceMenuAction::OpenModsFolder => {
                if let Some(instance) = self.selected_instance_data(ctx) {
                    let mods_dir = instance.instance_root.join("mods");
                    if let Err(error) = fs::create_dir_all(&mods_dir) {
                        self.action_error = Some(format!("{error}"));
                    } else if let Err(error) = open_path(&mods_dir) {
                        self.action_error = Some(error);
                    }
                }
                PageEvent::Handled
            }
            InstanceMenuAction::OpenLog => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    let active_log: Option<PathBuf> = ctx
                        .launch()
                        .latest_session_for(&instance_name)
                        .and_then(|session| session.phase.log_path().map(PathBuf::from));
                    modals.open(
                        LogViewerModal::open(ctx, instance_name, active_log),
                        |_page, _ctx, _modals, ()| {},
                    );
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Repair => {
                if let Some(instance) = self.selected_instance_data(ctx) {
                    if self.reject_if_running(ctx, &instance.instance_name) {
                        return PageEvent::Handled;
                    }
                    match instance.driver.game_version {
                        Some(game_version) => {
                            let loader_version = instance.driver.driver_version.map(Into::into);
                            let name = instance.instance_name.clone();
                            let driver = instance.driver.driver;
                            let title = t!("instances.confirm_repair", instance = name.as_str())
                                .into_owned();
                            modals.open(
                                Confirmation::open_with_action(
                                    title,
                                    t!("instances.repair_action"),
                                    (name, driver, game_version, loader_version),
                                ),
                                |_page, ctx, _modals, (name, driver, game, loader)| {
                                    ctx.install().start(name, driver, game, loader);
                                    PageEvent::Navigate(NavAction::Replace(ShellRoute::Downloads))
                                },
                            );
                        }
                        None => {
                            self.action_error =
                                Some(t!("instances.repair_unknown_version").into_owned());
                        }
                    }
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Remove => {
                if let Some(instance_name) = self.selected_instance(ctx) {
                    self.request_remove(ctx, modals, instance_name);
                }
                PageEvent::Handled
            }
            InstanceMenuAction::RemoveCorrupted => {
                let corrupted: Vec<(String, String)> = ctx
                    .instances()
                    .snapshot()
                    .view()
                    .data
                    .map(|report| {
                        report
                            .failures
                            .iter()
                            .map(|f| (f.instance_name.clone(), f.instance_name.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                if !corrupted.is_empty() {
                    modals.open(
                        Dropdown::open(t!("instances.remove_corrupted"), corrupted, 0),
                        |page, ctx, modals, name| {
                            page.request_remove(ctx, modals, name);
                        },
                    );
                }
                PageEvent::Handled
            }
            InstanceMenuAction::Refresh => {
                ctx.instances().clear_mutation_error();
                ctx.instances().refresh();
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
        if ctx.launch().is_running(instance_name) || ctx.install().is_instance_busy(instance_name) {
            self.action_error =
                Some(t!("instances.stop_before_change", instance = instance_name).into_owned());
            true
        } else {
            false
        }
    }
}

fn validate_instance_name(value: &str) -> Result<(), String> {
    validate_name(value).map_err(|_| t!("instances.invalid_name").into_owned())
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

fn render_launch_status(
    ctx: &Services,
    selected_instance: Option<&str>,
    frame: &mut Frame,
    area: Rect,
    theme: Theme,
) {
    let session: Option<LaunchSessionInfo> = selected_instance
        .and_then(|name| ctx.launch().latest_session_for(name))
        .or_else(|| ctx.launch().latest_session());

    let Some(session) = session else {
        frame.render_widget(
            Paragraph::new(Line::styled(
                t!("instances.hint"),
                Style::new().fg(theme.text_dim),
            ))
            .wrap(Wrap { trim: true }),
            area,
        );
        return;
    };

    let running_count = ctx.launch().running_count(&session.instance_name);
    let lines = match &session.phase {
        LaunchPhase::Preparing => {
            let spinner = ctx.ui().spinner_frame();
            let detail = match &session.account_name {
                Some(account) => format!(
                    "{spinner} {} ({} · {account})",
                    t!("instances.launching"),
                    session.instance_name
                ),
                None => format!(
                    "{spinner} {} ({})",
                    t!("instances.launching"),
                    session.instance_name
                ),
            };
            vec![Line::styled(detail, Style::new().fg(theme.accent))]
        }
        LaunchPhase::Running {
            pid,
            executable,
            log_path,
            ..
        } => {
            let mut header = t!(
                "instances.launched",
                instance = session.instance_name.as_str(),
                executable = executable.display()
            )
            .into_owned();
            if let Some(pid) = pid {
                header.push_str(&format!(" (PID {pid})"));
            }
            if running_count > 1 {
                header.push_str(&format!(
                    "  [{}]",
                    t!("home.running", count = running_count)
                ));
            }
            vec![
                Line::styled(header, Style::new().fg(theme.success)),
                Line::styled(
                    t!("instances.log", path = log_path.display()),
                    Style::new().fg(theme.text_dim),
                ),
            ]
        }
        LaunchPhase::Exited {
            log_path,
            status,
            duration_millis,
            killed,
            ..
        } => {
            let color = if *killed {
                theme.warning
            } else if status.contains("exit code: 0") || status.contains("exit status: 0") {
                theme.text_dim
            } else {
                theme.danger
            };
            vec![
                Line::styled(
                    format!(
                        "{}: {}",
                        session.instance_name,
                        t!(
                            "instances.process_exited",
                            status = status.as_str(),
                            duration = format_duration(*duration_millis)
                        )
                    ),
                    Style::new().fg(color),
                ),
                Line::styled(
                    t!("instances.log", path = log_path.display()),
                    Style::new().fg(theme.text_dim),
                ),
            ]
        }
        LaunchPhase::Failed(error) => vec![
            Line::styled(
                t!("instances.failed", error = error.as_str()),
                Style::new().fg(theme.danger),
            ),
            Line::styled(launch_error_hint(error), Style::new().fg(theme.warning)),
        ],
    };

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

pub(super) fn format_duration(duration_millis: u128) -> String {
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
