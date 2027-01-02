use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
};

use ratail::{HitMap, InputEvent, KeyChord, KeyHint, Modal, ModalOutcome, MouseKind};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, Padding, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    app::config::{
        InstanceConfig, RuntimeValidation, load_instance_config, simplified_path,
        validate_instance_launch_config,
    },
    pages::contents::settings::launch::{
        display_arguments, optional_text, parse_positive_optional, parse_window_size,
        split_arguments,
    },
    services::Services,
    t,
    theme::Theme,
    widgets::{
        list::{ClickActivation, ListAction, ListSelection},
        text_edit::{EditEvent, TextEdit},
    },
};

use super::details::centered_popup;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingRow {
    Account,
    JavaPath,
    JavaMajor,
    RuntimeValidation,
    HeapMin,
    HeapMax,
    WindowSize,
    ExtraJvm,
    ExtraGame,
    QuickPlayDisabled,
    QuickPlayServer,
    QuickPlayWorld,
    QuickPlayRealm,
}

impl SettingRow {
    const ALL: [Self; 13] = [
        Self::Account,
        Self::JavaPath,
        Self::JavaMajor,
        Self::RuntimeValidation,
        Self::HeapMin,
        Self::HeapMax,
        Self::WindowSize,
        Self::ExtraJvm,
        Self::ExtraGame,
        Self::QuickPlayDisabled,
        Self::QuickPlayServer,
        Self::QuickPlayWorld,
        Self::QuickPlayRealm,
    ];

    const fn is_stepper(self) -> bool {
        matches!(
            self,
            Self::Account | Self::RuntimeValidation | Self::QuickPlayDisabled
        )
    }

    fn label(self) -> String {
        match self {
            Self::Account => t!("instances.setting_account").into_owned(),
            Self::JavaPath => t!("settings.java_runtime").into_owned(),
            Self::JavaMajor => t!("instances.setting_java_major").into_owned(),
            Self::RuntimeValidation => t!("settings.validation").into_owned(),
            Self::HeapMin => t!("settings.heap_min").into_owned(),
            Self::HeapMax => t!("settings.heap_max").into_owned(),
            Self::WindowSize => t!("settings.window_size").into_owned(),
            Self::ExtraJvm => t!("settings.extra_jvm").into_owned(),
            Self::ExtraGame => t!("settings.extra_game").into_owned(),
            Self::QuickPlayDisabled => t!("instances.setting_disable_quick_play").into_owned(),
            Self::QuickPlayServer => t!("settings.quick_play_server").into_owned(),
            Self::QuickPlayWorld => t!("settings.quick_play_world").into_owned(),
            Self::QuickPlayRealm => t!("settings.quick_play_realm").into_owned(),
        }
    }
}

enum LoadState {
    Loading,
    Ready(Box<InstanceConfig>),
    Failed(String),
}

struct ActiveEdit {
    row: SettingRow,
    edit: TextEdit,
}

pub(super) struct InstanceSettingsModal {
    instance_name: String,
    state: LoadState,
    receiver: Receiver<Result<Option<InstanceConfig>, String>>,
    list: ListSelection,
    edit: Option<ActiveEdit>,
    error: Option<String>,
    saved: bool,
    hits: HitMap<()>,
}

impl InstanceSettingsModal {
    pub(super) fn open(ctx: &Services, instance_name: String) -> Self {
        let storage_root = ctx.config().snapshot().storage_root;
        let name = instance_name.clone();
        let redraw = ctx.ui().redraw().clone();
        let (sender, receiver) = mpsc::channel();
        tokio::spawn(async move {
            let result = load_instance_config(&storage_root, &name)
                .await
                .map_err(|error| format!("{error:#}"));
            if sender.send(result).is_ok() {
                redraw.trigger();
            }
        });
        Self {
            instance_name,
            state: LoadState::Loading,
            receiver,
            list: ListSelection::wrap(SettingRow::ALL.len())
                .with_click_activation(ClickActivation::Reselect),
            edit: None,
            error: None,
            saved: false,
            hits: HitMap::new(),
        }
    }

    fn selected_row(&self) -> SettingRow {
        SettingRow::ALL[self.list.index().min(SettingRow::ALL.len() - 1)]
    }

    fn begin_edit(&mut self, row: SettingRow) {
        let LoadState::Ready(config) = &self.state else {
            return;
        };
        let initial = match row {
            SettingRow::JavaPath => config
                .runtime
                .path
                .as_ref()
                .map(|path| simplified_path(path).display().to_string())
                .unwrap_or_default(),
            SettingRow::JavaMajor => config
                .runtime
                .java_major_version
                .map(|major| major.to_string())
                .unwrap_or_default(),
            SettingRow::HeapMin => config
                .launch
                .heap_min_mb
                .map(|v| v.to_string())
                .unwrap_or_default(),
            SettingRow::HeapMax => config
                .launch
                .heap_max_mb
                .map(|v| v.to_string())
                .unwrap_or_default(),
            SettingRow::WindowSize => {
                match (config.launch.window_width, config.launch.window_height) {
                    (Some(w), Some(h)) => format!("{w}x{h}"),
                    _ => String::new(),
                }
            }
            SettingRow::ExtraJvm => config
                .launch
                .extra_jvm_arguments
                .as_deref()
                .map(display_arguments)
                .unwrap_or_default(),
            SettingRow::ExtraGame => config
                .launch
                .extra_game_arguments
                .as_deref()
                .map(display_arguments)
                .unwrap_or_default(),
            SettingRow::QuickPlayServer => {
                config.launch.quick_play_server.clone().unwrap_or_default()
            }
            SettingRow::QuickPlayWorld => {
                config.launch.quick_play_world.clone().unwrap_or_default()
            }
            SettingRow::QuickPlayRealm => {
                config.launch.quick_play_realm.clone().unwrap_or_default()
            }
            SettingRow::Account | SettingRow::RuntimeValidation | SettingRow::QuickPlayDisabled => {
                return;
            }
        };
        self.error = None;
        self.saved = false;
        self.edit = Some(ActiveEdit {
            row,
            edit: TextEdit::new(initial),
        });
    }

    fn save(&mut self, ctx: &Services, next: InstanceConfig) -> Result<(), String> {
        validate_instance_launch_config(&next.launch).map_err(|error| format!("{error:#}"))?;
        ctx.instances()
            .save_config(self.instance_name.clone(), next.clone());
        self.state = LoadState::Ready(Box::new(next));
        self.error = None;
        self.saved = true;
        Ok(())
    }

    fn step_row(&mut self, ctx: &Services, row: SettingRow, forward: bool) {
        let LoadState::Ready(next) = self.clone_ready() else {
            return;
        };
        let mut next = *next;
        match row {
            SettingRow::Account => {
                let accounts: Vec<_> = ctx
                    .accounts()
                    .state()
                    .snapshot()
                    .view()
                    .data
                    .map(|state| state.accounts.iter().map(|acc| acc.id).collect())
                    .unwrap_or_default();
                let mut options = vec![None];
                options.extend(accounts.into_iter().map(Some));
                let pos = options
                    .iter()
                    .position(|id| *id == next.account_id)
                    .unwrap_or(0);
                let next_idx = if forward {
                    (pos + 1) % options.len()
                } else {
                    (pos + options.len() - 1) % options.len()
                };
                next.account_id = options[next_idx];
            }
            SettingRow::RuntimeValidation => {
                next.runtime.validation = match (next.runtime.validation, forward) {
                    (None, true) => Some(RuntimeValidation::Strict),
                    (Some(RuntimeValidation::Strict), true) => Some(RuntimeValidation::Disabled),
                    (Some(RuntimeValidation::Disabled), true) => None,
                    (None, false) => Some(RuntimeValidation::Disabled),
                    (Some(RuntimeValidation::Disabled), false) => Some(RuntimeValidation::Strict),
                    (Some(RuntimeValidation::Strict), false) => None,
                };
            }
            SettingRow::QuickPlayDisabled => {
                next.launch.quick_play_disabled = !next.launch.quick_play_disabled;
                if next.launch.quick_play_disabled {
                    next.launch.quick_play_server = None;
                    next.launch.quick_play_world = None;
                    next.launch.quick_play_realm = None;
                }
            }
            _ => return,
        }
        if let Err(error) = self.save(ctx, next) {
            self.error = Some(error);
            self.saved = false;
        }
    }

    fn clear_row(&mut self, ctx: &Services, row: SettingRow) {
        let LoadState::Ready(next) = self.clone_ready() else {
            return;
        };
        let mut next = *next;
        match row {
            SettingRow::Account => next.account_id = None,
            SettingRow::JavaPath => next.runtime.path = None,
            SettingRow::JavaMajor => next.runtime.java_major_version = None,
            SettingRow::RuntimeValidation => next.runtime.validation = None,
            SettingRow::HeapMin => next.launch.heap_min_mb = None,
            SettingRow::HeapMax => next.launch.heap_max_mb = None,
            SettingRow::WindowSize => {
                next.launch.window_width = None;
                next.launch.window_height = None;
            }
            SettingRow::ExtraJvm => next.launch.extra_jvm_arguments = None,
            SettingRow::ExtraGame => next.launch.extra_game_arguments = None,
            SettingRow::QuickPlayDisabled => next.launch.quick_play_disabled = false,
            SettingRow::QuickPlayServer => next.launch.quick_play_server = None,
            SettingRow::QuickPlayWorld => next.launch.quick_play_world = None,
            SettingRow::QuickPlayRealm => next.launch.quick_play_realm = None,
        }
        if let Err(error) = self.save(ctx, next) {
            self.error = Some(error);
            self.saved = false;
        }
    }

    fn commit_edit(&mut self, ctx: &Services) {
        let Some(active) = &self.edit else {
            return;
        };
        let row = active.row;
        let value = active.edit.input().to_owned();
        let LoadState::Ready(next) = self.clone_ready() else {
            self.edit = None;
            return;
        };
        let mut next = *next;

        let parse_result: Result<(), String> = (|| {
            match row {
                SettingRow::JavaPath => {
                    next.runtime.path = optional_text(&value).map(PathBuf::from);
                }
                SettingRow::JavaMajor => {
                    next.runtime.java_major_version = parse_positive_optional(&value)?;
                }
                SettingRow::HeapMin => {
                    next.launch.heap_min_mb = parse_positive_optional(&value)?;
                }
                SettingRow::HeapMax => {
                    next.launch.heap_max_mb = parse_positive_optional(&value)?;
                }
                SettingRow::WindowSize => {
                    (next.launch.window_width, next.launch.window_height) =
                        parse_window_size(&value)?;
                }
                SettingRow::ExtraJvm => {
                    let args = split_arguments(&value);
                    next.launch.extra_jvm_arguments = (!args.is_empty()).then_some(args);
                }
                SettingRow::ExtraGame => {
                    let args = split_arguments(&value);
                    next.launch.extra_game_arguments = (!args.is_empty()).then_some(args);
                }
                SettingRow::QuickPlayServer => {
                    next.launch.quick_play_server = optional_text(&value);
                    if next.launch.quick_play_server.is_some() {
                        next.launch.quick_play_disabled = false;
                    }
                }
                SettingRow::QuickPlayWorld => {
                    next.launch.quick_play_world = optional_text(&value);
                    if next.launch.quick_play_world.is_some() {
                        next.launch.quick_play_disabled = false;
                    }
                }
                SettingRow::QuickPlayRealm => {
                    next.launch.quick_play_realm = optional_text(&value);
                    if next.launch.quick_play_realm.is_some() {
                        next.launch.quick_play_disabled = false;
                    }
                }
                SettingRow::Account
                | SettingRow::RuntimeValidation
                | SettingRow::QuickPlayDisabled => {}
            }
            Ok(())
        })();

        match parse_result.and_then(|()| self.save(ctx, next)) {
            Ok(()) => {
                self.edit = None;
            }
            Err(error) => {
                self.error = Some(error);
                self.saved = false;
            }
        }
    }

    fn clone_ready(&self) -> LoadState {
        match &self.state {
            LoadState::Ready(cfg) => LoadState::Ready(cfg.clone()),
            LoadState::Loading => LoadState::Loading,
            LoadState::Failed(err) => LoadState::Failed(err.clone()),
        }
    }

    fn value_display(&self, ctx: &Services, config: &InstanceConfig, row: SettingRow) -> String {
        if let Some(active) = &self.edit
            && active.row == row
        {
            return active.edit.cursor_display();
        }
        let inherit = t!("instances.inherit_global").into_owned();
        match row {
            SettingRow::Account => match config.account_id {
                None => inherit,
                Some(account_id) => ctx
                    .accounts()
                    .state()
                    .snapshot()
                    .view()
                    .data
                    .and_then(|state| state.accounts.iter().find(|acc| acc.id == account_id))
                    .map(|acc| format!("{} ({})", acc.name, acc.authorizer_label()))
                    .unwrap_or_else(|| account_id.to_string()),
            },
            SettingRow::JavaPath => config
                .runtime
                .path
                .as_ref()
                .map(|path| simplified_path(path).display().to_string())
                .unwrap_or(inherit),
            SettingRow::JavaMajor => config
                .runtime
                .java_major_version
                .map(|major| t!("common.java_version", major = major).into_owned())
                .unwrap_or(inherit),
            SettingRow::RuntimeValidation => config
                .runtime
                .validation
                .map(|mode| mode.label().into_owned())
                .unwrap_or(inherit),
            SettingRow::HeapMin => config
                .launch
                .heap_min_mb
                .map(|mb| format!("{mb} MB"))
                .unwrap_or(inherit),
            SettingRow::HeapMax => config
                .launch
                .heap_max_mb
                .map(|mb| format!("{mb} MB"))
                .unwrap_or(inherit),
            SettingRow::WindowSize => {
                match (config.launch.window_width, config.launch.window_height) {
                    (Some(w), Some(h)) => format!("{w}x{h}"),
                    _ => inherit,
                }
            }
            SettingRow::ExtraJvm => config
                .launch
                .extra_jvm_arguments
                .as_deref()
                .map(display_arguments)
                .unwrap_or(inherit),
            SettingRow::ExtraGame => config
                .launch
                .extra_game_arguments
                .as_deref()
                .map(display_arguments)
                .unwrap_or(inherit),
            SettingRow::QuickPlayDisabled => {
                if config.launch.quick_play_disabled {
                    t!("common.disabled").into_owned()
                } else {
                    inherit
                }
            }
            SettingRow::QuickPlayServer => {
                config.launch.quick_play_server.clone().unwrap_or(inherit)
            }
            SettingRow::QuickPlayWorld => config.launch.quick_play_world.clone().unwrap_or(inherit),
            SettingRow::QuickPlayRealm => config.launch.quick_play_realm.clone().unwrap_or(inherit),
        }
    }
}

impl Modal<Services> for InstanceSettingsModal {
    type Value = ();

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> ModalOutcome<Self::Value> {
        if let Some(active) = self.edit.as_mut() {
            if let InputEvent::Mouse(mouse) = input {
                if matches!(mouse.kind, MouseKind::Click | MouseKind::RightClick)
                    && self.hits.hit_mouse_copied(mouse).is_none()
                {
                    self.edit = None;
                    self.error = None;
                }
                return ModalOutcome::Handled;
            }
            return match active.edit.handle_input(&input) {
                EditEvent::Changed => {
                    self.error = None;
                    ModalOutcome::Handled
                }
                EditEvent::Moved => ModalOutcome::Handled,
                EditEvent::Submit => {
                    self.commit_edit(ctx);
                    ModalOutcome::Handled
                }
                EditEvent::Cancel => {
                    self.edit = None;
                    self.error = None;
                    ModalOutcome::Handled
                }
                EditEvent::Unhandled => ModalOutcome::Handled,
            };
        }

        if let InputEvent::Mouse(mouse) = input
            && matches!(mouse.kind, MouseKind::Click | MouseKind::RightClick)
            && self.hits.hit_mouse_copied(mouse).is_none()
        {
            return ModalOutcome::Completed(());
        }

        if !matches!(self.state, LoadState::Ready(_)) {
            if matches!(
                input.key().map(|k| k.code),
                Some(KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'Q'))
            ) {
                return ModalOutcome::Completed(());
            }
            return ModalOutcome::Handled;
        }

        match self.list.handle_input(&input) {
            ListAction::Changed => {
                self.error = None;
                return ModalOutcome::Handled;
            }
            ListAction::Activate(_) => {
                let row = self.selected_row();
                if row.is_stepper() {
                    self.step_row(ctx, row, true);
                } else {
                    self.begin_edit(row);
                }
                return ModalOutcome::Handled;
            }
            ListAction::Ignored => {}
        }

        let Some(key) = input.key() else {
            return ModalOutcome::Ignored;
        };
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return ModalOutcome::Ignored;
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'Q') => ModalOutcome::Completed(()),
            KeyCode::Left => {
                let row = self.selected_row();
                if row.is_stepper() {
                    self.step_row(ctx, row, false);
                }
                ModalOutcome::Handled
            }
            KeyCode::Right | KeyCode::Char(' ') => {
                let row = self.selected_row();
                if row.is_stepper() {
                    self.step_row(ctx, row, true);
                } else if key.code == KeyCode::Char(' ') {
                    self.begin_edit(row);
                }
                ModalOutcome::Handled
            }
            KeyCode::Char('c' | 'C') | KeyCode::Backspace | KeyCode::Delete => {
                let row = self.selected_row();
                self.clear_row(ctx, row);
                ModalOutcome::Handled
            }
            _ => ModalOutcome::Ignored,
        }
    }

    fn poll(&mut self, _ctx: &Services) -> ModalOutcome<Self::Value> {
        if !matches!(self.state, LoadState::Loading) {
            return ModalOutcome::Ignored;
        }
        match self.receiver.try_recv() {
            Ok(Ok(config)) => {
                self.state = LoadState::Ready(Box::new(config.unwrap_or_default()));
                ModalOutcome::Handled
            }
            Ok(Err(error)) => {
                self.state = LoadState::Failed(error);
                ModalOutcome::Handled
            }
            Err(TryRecvError::Empty) => ModalOutcome::Ignored,
            Err(TryRecvError::Disconnected) => {
                self.state = LoadState::Failed("instance config loader stopped".to_owned());
                ModalOutcome::Handled
            }
        }
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        let theme = ctx.ui().theme();
        let popup = centered_popup(area, 82, 20);
        frame.render_widget(Clear, popup);

        let block = Block::default()
            .title(format!(
                " {} — {} ",
                t!("instances.settings_title"),
                self.instance_name
            ))
            .title_style(Style::new().fg(theme.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(theme.border_focused))
            .padding(Padding::new(2, 2, 1, 0));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        self.hits.register(popup, ());

        match &self.state {
            LoadState::Loading => {
                frame.render_widget(
                    Paragraph::new(Line::styled(
                        format!("{} {}", ctx.ui().spinner_frame(), t!("common.loading")),
                        Style::new().fg(theme.text_dim),
                    )),
                    inner,
                );
            }
            LoadState::Failed(error) => {
                frame.render_widget(
                    Paragraph::new(Line::styled(
                        t!("instances.details_config_error", error = error.as_str()),
                        Style::new().fg(theme.danger),
                    ))
                    .wrap(Wrap { trim: true }),
                    inner,
                );
            }
            LoadState::Ready(config) => {
                let config = (**config).clone();
                let [list_area, _gap, status_area] = Layout::vertical([
                    Constraint::Fill(1),
                    Constraint::Length(1),
                    Constraint::Length(2),
                ])
                .areas(inner);

                let items: Vec<ListItem> = SettingRow::ALL
                    .iter()
                    .map(|&row| {
                        let value = self.value_display(ctx, &config, row);
                        let is_editing = self.edit.as_ref().is_some_and(|e| e.row == row);
                        let display_value = if row.is_stepper() && !is_editing {
                            format!("◂ {value} ▸")
                        } else {
                            value
                        };
                        setting_line(row.label(), display_value, is_editing, theme)
                    })
                    .collect();

                self.list.set_area(list_area, items.len());
                frame.render_stateful_widget(
                    List::new(items).highlight_style(theme.selection_style()),
                    list_area,
                    self.list.state_mut(),
                );

                let status_line = if let Some(error) = &self.error {
                    Line::styled(error.clone(), Style::new().fg(theme.danger))
                } else if let Some(error) = ctx.instances().mutation_error() {
                    Line::styled(error, Style::new().fg(theme.danger))
                } else if self.edit.is_some() {
                    Line::styled(t!("settings.edit_help"), Style::new().fg(theme.text_dim))
                } else if self.saved {
                    Line::styled(t!("settings.saved"), Style::new().fg(theme.success))
                } else {
                    Line::styled(
                        t!("instances.settings_help"),
                        Style::new().fg(theme.text_dim),
                    )
                };
                frame.render_widget(
                    Paragraph::new(status_line).wrap(Wrap { trim: true }),
                    status_area,
                );
            }
        }
    }

    fn keybindings(&self) -> Vec<KeyHint> {
        if self.edit.is_some() {
            vec![
                KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.save")),
                KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.cancel")),
            ]
        } else {
            vec![
                KeyHint::label("↑/↓", t!("common.field")),
                KeyHint::label("←/→", t!("common.change")),
                KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.edit")),
                KeyHint::new(KeyChord::char('c'), t!("instances.reset_inherit")),
                KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.return")),
            ]
        }
    }
}

fn setting_line(label: String, value: String, editing: bool, theme: Theme) -> ListItem<'static> {
    const LABEL_WIDTH: usize = 24;
    let padding = LABEL_WIDTH.saturating_sub(UnicodeWidthStr::width(label.as_str()));
    let value_style = if editing {
        Style::new().fg(theme.accent)
    } else {
        Style::new()
    };
    ListItem::new(Line::from(vec![
        Span::styled(
            format!("{label}{}", " ".repeat(padding)),
            Style::new().fg(theme.text_dim),
        ),
        Span::styled(value, value_style),
    ]))
}
