use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

use elemental::core::runtime::distribution::Distribution;
use ratail::{
    HitMap, InputEvent, KeyChord, KeyHint, Modal, ModalOutcome, MouseKind, SnapshotStatus,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    style::Style,
    text::{Line, Span},
};

use crate::app::config::{LauncherConfig, simplified_path, validate_custom_runtime};
use crate::services::Services;
use crate::t;
use crate::theme::Theme;
use crate::widgets::{
    cycle::Cycle,
    dropdown::Dropdown,
    filepicker::{FilePicker, FilePickerMode, FilePickerOptions},
    list::{ClickActivation, ListAction, ListSelection},
    spinner,
    stepper::StepPart,
    text_edit::{EditEvent, TextEdit},
};

use super::pane::{self, PaneAreas, PaneEvent, RowHint, SettingsPane};

#[derive(Debug, Clone, PartialEq, Eq)]
enum RuntimeChoice {
    Auto,
    Path(PathBuf),
    Add,
}

#[derive(Debug)]
pub(super) struct RuntimePane {
    selected: ListSelection,
    runtime_dropdown: Option<Dropdown<RuntimeChoice>>,
    picker: Option<FilePicker>,
    edit: Option<TextEdit>,
    custom_runtime_paths: Vec<PathBuf>,
    steppers: HitMap<(usize, StepPart)>,
    error: Option<String>,
}

impl Default for RuntimePane {
    fn default() -> Self {
        Self {
            selected: ListSelection::clamp().with_click_activation(ClickActivation::Single),
            runtime_dropdown: None,
            picker: None,
            edit: None,
            custom_runtime_paths: Vec::new(),
            steppers: HitMap::new(),
            error: None,
        }
    }
}

impl SettingsPane for RuntimePane {
    fn title(&self) -> Cow<'static, str> {
        t!("settings.tab_runtime")
    }

    fn init(&mut self, ctx: &Services) {
        if ctx.runtimes().snapshot().view().status == SnapshotStatus::Idle {
            ctx.runtimes().load();
        }
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, areas: PaneAreas, theme: Theme) {
        self.steppers.clear();
        let config = ctx.config().snapshot();
        self.custom_runtime_paths = config.custom_runtime_paths.clone();

        let snapshot = ctx.runtimes().snapshot();
        let runtimes = snapshot
            .view()
            .data
            .map(|runtimes| runtimes.as_slice())
            .unwrap_or(&[]);
        let java = choice_label(
            &current_choice(&config),
            runtimes,
            &config.custom_runtime_paths,
        );
        let validation = config.runtime_validation.label().into_owned();
        let java_row = if let Some(edit) = &self.edit {
            pane::row(
                0,
                self.selected.index(),
                &t!("settings.java_runtime"),
                edit.cursor_display(),
                theme,
            )
        } else {
            pane::stepper_row(
                0,
                self.selected.index(),
                &t!("settings.java_runtime"),
                &java,
                theme,
            )
        };
        let rows = vec![
            java_row,
            pane::stepper_row(
                1,
                self.selected.index(),
                &t!("settings.validation"),
                &validation,
                theme,
            ),
        ];

        pane::render_rows(frame, areas.body, rows, &mut self.selected, theme);
        let offset = self.selected.offset();
        if self.edit.is_none() {
            pane::register_stepper(
                areas.body,
                offset,
                0,
                &java,
                theme,
                &mut self.steppers,
                |part| (0, part),
            );
        }
        pane::register_stepper(
            areas.body,
            offset,
            1,
            &validation,
            theme,
            &mut self.steppers,
            |part| (1, part),
        );
        let anchor = pane::row_anchor(areas.body, offset, self.selected.index());
        if let Some(popup) = &mut self.runtime_dropdown {
            popup.set_anchor(anchor);
            popup.render(ctx, frame, areas.full);
        }
        if let Some(popup) = &mut self.picker {
            popup.render(ctx, frame, areas.full);
        }
    }

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent {
        if self.edit.is_some() {
            return self.on_edit_input(ctx, input);
        }
        if let Some(popup) = &mut self.picker {
            return match popup.on_input(ctx, input) {
                ModalOutcome::Ignored => PaneEvent::Ignored,
                ModalOutcome::Handled => PaneEvent::Handled,
                ModalOutcome::Cancelled => {
                    self.picker = None;
                    PaneEvent::Handled
                }
                ModalOutcome::Completed(path) => {
                    self.picker = None;
                    if self.add_runtime(ctx, path) {
                        self.runtime_dropdown = None;
                    }
                    PaneEvent::Handled
                }
            };
        }

        if self.runtime_dropdown.is_some() {
            if let Some(key) = input.key()
                && key.code == KeyCode::Delete
                && !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && let Some(path) = self.selected_custom_runtime(ctx)
            {
                self.runtime_dropdown = None;
                self.remove_custom_runtime(ctx, &path);
                return PaneEvent::Handled;
            }

            let popup = self
                .runtime_dropdown
                .as_mut()
                .expect("runtime dropdown checked above");
            return match popup.on_input(ctx, input) {
                ModalOutcome::Ignored => PaneEvent::Ignored,
                ModalOutcome::Handled => PaneEvent::Handled,
                ModalOutcome::Cancelled => {
                    self.runtime_dropdown = None;
                    PaneEvent::Handled
                }
                ModalOutcome::Completed(choice) => {
                    self.select_runtime(ctx, choice);
                    PaneEvent::Handled
                }
            };
        }

        if let InputEvent::Mouse(mouse) = input
            && matches!(mouse.kind, MouseKind::Click | MouseKind::DoubleClick)
            && let Some(hit) = self.steppers.hit_mouse_copied(mouse)
        {
            let (row, part) = hit.id;
            self.selected.select(Some(row));
            match (row, part) {
                (0, StepPart::Decrement) => self.adjust(ctx, false),
                (0, StepPart::Increment) => self.adjust(ctx, true),
                (0, StepPart::Value) => self.open_runtime_dropdown(ctx),
                (1, _) => self.activate(ctx),
                _ => {}
            }
            return PaneEvent::Handled;
        }

        match self.selected.handle_input(&input) {
            ListAction::Changed => return PaneEvent::Handled,
            ListAction::Activate(_) => {
                self.activate(ctx);
                return PaneEvent::Handled;
            }
            ListAction::Ignored => {}
        }

        let Some(key) = input.key() else {
            return PaneEvent::Ignored;
        };
        match key.code {
            KeyCode::Left => {
                self.adjust(ctx, false);
                PaneEvent::Handled
            }
            KeyCode::Right => {
                self.adjust(ctx, true);
                PaneEvent::Handled
            }
            KeyCode::Char('e' | 'E')
                if self.selected.index() == 0
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                let initial = ctx
                    .config()
                    .snapshot()
                    .java_runtime_path
                    .map(|p| simplified_path(&p).display().to_string())
                    .unwrap_or_default();
                self.error = None;
                self.edit = Some(TextEdit::new(initial));
                PaneEvent::Handled
            }
            KeyCode::Char('r' | 'R')
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                ctx.runtimes().refresh();
                PaneEvent::Handled
            }
            _ => PaneEvent::Ignored,
        }
    }

    fn hints(&self) -> Vec<KeyHint> {
        if self.edit.is_some() {
            return pane::edit_hints();
        }
        if let Some(popup) = &self.picker {
            return popup.keybindings();
        }
        if let Some(popup) = &self.runtime_dropdown {
            let mut hints = popup.keybindings();
            if self.selected_custom_runtime_hint() {
                hints.push(KeyHint::new(
                    KeyChord::plain(KeyCode::Delete),
                    t!("settings.remove_custom_runtime"),
                ));
            }
            return hints;
        }

        let row = if self.selected.index() == 0 {
            RowHint::Select
        } else {
            RowHint::Toggle
        };
        let mut hints = pane::row_hints(row);
        if self.selected.index() == 0 {
            hints.push(KeyHint::new(KeyChord::char('e'), t!("settings.type_path")));
        }
        hints.push(KeyHint::new(KeyChord::char('r'), t!("common.refresh")));
        hints
    }

    fn is_modal(&self) -> bool {
        self.runtime_dropdown.is_some() || self.picker.is_some() || self.edit.is_some()
    }

    fn status(&self, ctx: &Services, theme: Theme) -> Option<Line<'static>> {
        if let Some(error) = &self.error {
            return Some(Line::styled(error.clone(), Style::new().fg(theme.danger)));
        }
        if self.edit.is_some() {
            return Some(pane::edit_status(theme));
        }

        let snapshot = ctx.runtimes().snapshot();
        let view = snapshot.view();
        if view.status == SnapshotStatus::Loading {
            ctx.ui().request_frame(spinner::INTERVAL);
            return Some(Line::from(vec![
                Span::raw(spinner::frame()),
                Span::styled(
                    format!(" {}", t!("settings.runtime_loading")),
                    Style::new().fg(theme.text_dim),
                ),
            ]));
        }
        if let Some(error) = view.error {
            return Some(Line::styled(
                t!(
                    "settings.runtime_detect_failed",
                    error = format!("{error:#}")
                ),
                Style::new().fg(theme.danger),
            ));
        }
        let invalid = ctx.runtimes().invalid_custom_paths();
        if let Some(missing) = invalid.first() {
            return Some(Line::styled(
                t!(
                    "settings.runtime_pinned_missing",
                    path = simplified_path(missing).display().to_string()
                ),
                Style::new().fg(theme.warning),
            ));
        }
        match view.data {
            Some(runtimes) => match current_choice(&ctx.config().snapshot()) {
                RuntimeChoice::Path(path)
                    if runtimes
                        .iter()
                        .any(|runtime| same_path(runtime.path(), &path)) =>
                {
                    Some(Line::styled(
                        t!(
                            "settings.runtime_selected_path",
                            path = simplified_path(&path).display().to_string()
                        ),
                        Style::new().fg(theme.text_dim),
                    ))
                }
                RuntimeChoice::Path(path) => Some(Line::styled(
                    t!(
                        "settings.runtime_pinned_missing",
                        path = simplified_path(&path).display().to_string()
                    ),
                    Style::new().fg(theme.danger),
                )),
                _ if runtimes.is_empty() => Some(Line::styled(
                    t!("settings.runtime_empty"),
                    Style::new().fg(theme.text_dim),
                )),
                _ => None,
            },
            None => None,
        }
    }
}

impl RuntimePane {
    fn activate(&mut self, ctx: &Services) {
        match self.selected.index() {
            0 => self.open_runtime_dropdown(ctx),
            1 => self.toggle_validation(ctx),
            _ => {}
        }
    }

    fn toggle_validation(&mut self, ctx: &Services) {
        let mut config = ctx.config().snapshot();
        config.runtime_validation = config.runtime_validation.toggled();
        self.apply(ctx, config);
    }

    fn adjust(&mut self, ctx: &Services, forward: bool) {
        if self.selected.index() == 1 {
            self.toggle_validation(ctx);
            return;
        }
        if self.selected.index() != 0 {
            return;
        }

        let snapshot = ctx.runtimes().snapshot();
        let runtimes = snapshot
            .view()
            .data
            .map(|runtimes| runtimes.as_slice())
            .unwrap_or(&[]);
        let config = ctx.config().snapshot();
        let current = current_choice(&config);
        let choices = runtime_cycle_choices(&config, &current, runtimes);
        let Some(choice) = Cycle::new(&choices).step(&current, forward).cloned() else {
            return;
        };
        self.select_runtime(ctx, choice);
    }

    fn on_edit_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent {
        if let InputEvent::Mouse(mouse) = input {
            if matches!(mouse.kind, MouseKind::Click | MouseKind::RightClick)
                && self.selected.row_at(mouse.column, mouse.row) != Some(0)
            {
                self.edit = None;
                self.error = None;
            }
            return PaneEvent::Handled;
        }
        let event = self
            .edit
            .as_mut()
            .map(|edit| edit.handle_input(&input))
            .unwrap_or(EditEvent::Unhandled);
        match event {
            EditEvent::Submit => {
                let Some(edit) = self.edit.take() else {
                    return PaneEvent::Handled;
                };
                let value = edit.input().trim();
                if value.is_empty() {
                    let mut config = ctx.config().snapshot();
                    config.java_runtime_path = None;
                    self.apply(ctx, config);
                } else if !self.add_runtime(ctx, PathBuf::from(value)) {
                    self.edit = Some(edit);
                }
                PaneEvent::Handled
            }
            EditEvent::Cancel => {
                self.edit = None;
                self.error = None;
                PaneEvent::Handled
            }
            EditEvent::Changed => {
                self.error = None;
                PaneEvent::Handled
            }
            EditEvent::Moved => PaneEvent::Handled,
            EditEvent::Unhandled => PaneEvent::Ignored,
        }
    }

    fn open_runtime_dropdown(&mut self, ctx: &Services) {
        let snapshot = ctx.runtimes().snapshot();
        let runtimes = snapshot
            .view()
            .data
            .map(|runtimes| runtimes.as_slice())
            .unwrap_or(&[]);
        let config = ctx.config().snapshot();
        let current = current_choice(&config);
        let mut choices = runtime_cycle_choices(&config, &current, runtimes);
        choices.push(RuntimeChoice::Add);
        let selected = choices
            .iter()
            .position(|choice| *choice == current)
            .unwrap_or(0);
        let options = choices
            .into_iter()
            .map(|choice| {
                (
                    choice_label(&choice, runtimes, &config.custom_runtime_paths),
                    choice,
                )
            })
            .collect();

        self.runtime_dropdown = Some(Dropdown::open(
            t!("settings.runtime_picker"),
            options,
            selected,
        ));
    }

    fn select_runtime(&mut self, ctx: &Services, choice: RuntimeChoice) {
        match choice {
            RuntimeChoice::Auto => {
                let mut config = ctx.config().snapshot();
                config.java_runtime_path = None;
                self.runtime_dropdown = None;
                self.apply(ctx, config);
            }
            RuntimeChoice::Path(path) => {
                let mut config = ctx.config().snapshot();
                config.java_runtime_path = Some(path);
                self.runtime_dropdown = None;
                self.apply(ctx, config);
            }
            RuntimeChoice::Add => self.open_picker(&ctx.config().snapshot()),
        }
    }

    fn open_picker(&mut self, config: &LauncherConfig) {
        let start = std::env::current_dir().unwrap_or_else(|_| config.storage_root.clone());
        self.picker = Some(FilePicker::open(
            FilePickerOptions {
                cwd: start,
                preferred_extensions: Vec::new(),
            },
            FilePickerMode::Directory,
            t!("settings.pick_directory"),
        ));
    }

    fn add_runtime(&mut self, ctx: &Services, path: PathBuf) -> bool {
        let path = match validate_custom_runtime(&path) {
            Ok(path) => path,
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                return false;
            }
        };

        let mut config = ctx.config().snapshot();
        if !config.custom_runtime_paths.contains(&path) {
            config.custom_runtime_paths.push(path.clone());
        }
        config.java_runtime_path = Some(path);
        self.apply(ctx, config);
        self.error.is_none()
    }

    fn remove_custom_runtime(&mut self, ctx: &Services, path: &Path) {
        let mut config = ctx.config().snapshot();
        let Some(index) = config
            .custom_runtime_paths
            .iter()
            .position(|custom| custom == path)
        else {
            return;
        };

        config.custom_runtime_paths.remove(index);
        if config.java_runtime_path.as_deref() == Some(path) {
            config.java_runtime_path = None;
        }
        self.apply(ctx, config);
    }

    fn selected_custom_runtime(&self, ctx: &Services) -> Option<PathBuf> {
        let RuntimeChoice::Path(path) = self.runtime_dropdown.as_ref()?.selected_value()? else {
            return None;
        };
        ctx.config()
            .snapshot()
            .custom_runtime_paths
            .iter()
            .find(|custom| custom.as_path() == path.as_path())
            .cloned()
    }

    fn selected_custom_runtime_hint(&self) -> bool {
        match self
            .runtime_dropdown
            .as_ref()
            .and_then(|dropdown| dropdown.selected_value())
        {
            Some(RuntimeChoice::Path(path)) => self
                .custom_runtime_paths
                .iter()
                .any(|custom| custom.as_path() == path.as_path()),
            _ => false,
        }
    }

    fn apply(&mut self, ctx: &Services, config: LauncherConfig) {
        match ctx.update_config(config) {
            Ok(()) => self.error = None,
            Err(error) => self.error = Some(error),
        }
    }
}

fn current_choice(config: &LauncherConfig) -> RuntimeChoice {
    if let Some(path) = &config.java_runtime_path {
        RuntimeChoice::Path(path.clone())
    } else {
        RuntimeChoice::Auto
    }
}

fn runtime_cycle_choices(
    config: &LauncherConfig,
    current: &RuntimeChoice,
    runtimes: &[Distribution],
) -> Vec<RuntimeChoice> {
    let mut choices = vec![RuntimeChoice::Auto];
    for runtime in runtimes {
        let choice = RuntimeChoice::Path(simplified_path(runtime.path()).to_path_buf());
        if !choices.contains(&choice) {
            choices.push(choice);
        }
    }
    for path in &config.custom_runtime_paths {
        let choice = RuntimeChoice::Path(path.clone());
        if !choices.contains(&choice) {
            choices.push(choice);
        }
    }
    if !choices.contains(current) {
        choices.push(current.clone());
    }
    choices
}

fn choice_label(
    choice: &RuntimeChoice,
    runtimes: &[Distribution],
    custom_paths: &[PathBuf],
) -> String {
    match choice {
        RuntimeChoice::Auto => t!("settings.runtime_auto").into_owned(),
        RuntimeChoice::Path(path) => {
            let base = runtimes
                .iter()
                .find(|runtime| same_path(runtime.path(), path))
                .map(runtime_label)
                .unwrap_or_else(|| simplified_path(path).display().to_string());
            if custom_paths.iter().any(|custom| same_path(custom, path)) {
                format!("{base} [{}]", t!("common.custom"))
            } else {
                base
            }
        }
        RuntimeChoice::Add => t!("settings.add_runtime").into_owned(),
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    simplified_path(left) == simplified_path(right)
}

fn runtime_label(runtime: &Distribution) -> String {
    let release = runtime.release();
    let version = runtime
        .java_major_version()
        .map(|major| t!("common.java_version", major = major).into_owned())
        .or_else(|| release.and_then(|release| release.jre_version.clone()))
        .unwrap_or_else(|| t!("settings.runtime_unknown").into_owned());

    let mut parts = vec![version];
    if let Some(implementor) = release.and_then(|release| release.implementor.clone()) {
        parts.push(implementor);
    }
    if let Some(architecture) = release.and_then(|release| release.architecture.clone()) {
        parts.push(architecture);
    }
    parts.push(runtime.provider().to_owned());
    parts.join(" · ")
}
