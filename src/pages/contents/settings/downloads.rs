use std::{borrow::Cow, fs};

use ratail::{HitMap, InputEvent, KeyChord, KeyHint, MouseKind};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    style::Style,
    text::Line,
};

use crate::app::{
    mirrors::{self, MirrorProfile},
    shell::open_path,
};
use crate::services::Services;
use crate::t;
use crate::theme::Theme;
use crate::widgets::{
    list::{ClickActivation, ListAction, ListSelection},
    stepper::StepPart,
    text_edit::{EditEvent, TextEdit},
};

use super::pane::{self, PaneAreas, PaneEvent, RowHint, SettingsPane};

const MIN_PARALLELISM: usize = 1;
const MAX_PARALLELISM: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum Row {
    Mirror = 0,
    Parallelism = 1,
    ConnectTimeout = 2,
    ReadTimeout = 3,
    RetryAttempts = 4,
    RetryInitialBackoff = 5,
    RetryMaxBackoff = 6,
    Proxy = 7,
}

const ROWS: [Row; 8] = [
    Row::Mirror,
    Row::Parallelism,
    Row::ConnectTimeout,
    Row::ReadTimeout,
    Row::RetryAttempts,
    Row::RetryInitialBackoff,
    Row::RetryMaxBackoff,
    Row::Proxy,
];

impl Row {
    const fn index(self) -> usize {
        self as usize
    }

    fn from_index(index: usize) -> Option<Self> {
        ROWS.get(index).copied()
    }

    const fn is_text_row(self) -> bool {
        matches!(self, Self::Proxy)
    }
}

#[derive(Debug)]
pub(super) struct DownloadsPane {
    selection: ListSelection,
    steppers: HitMap<(usize, StepPart)>,
    edit: Option<(Row, TextEdit)>,
    error: Option<String>,
}

impl Default for DownloadsPane {
    fn default() -> Self {
        Self {
            selection: ListSelection::clamp().with_click_activation(ClickActivation::Single),
            steppers: HitMap::new(),
            edit: None,
            error: None,
        }
    }
}

impl SettingsPane for DownloadsPane {
    fn title(&self) -> Cow<'static, str> {
        t!("settings.tab_downloads")
    }

    fn init(&mut self, ctx: &Services) {
        self.reload_mirrors(ctx);
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, areas: PaneAreas, theme: Theme) {
        self.steppers.clear();
        let config = ctx.config().snapshot();
        let mirrors = ctx.config().mirrors();
        let mirror_label = mirror_label(&config, &mirrors);
        let numeric_values = [
            (
                Row::Parallelism,
                t!("settings.parallel_downloads").into_owned(),
                config.download_parallelism.to_string(),
            ),
            (
                Row::ConnectTimeout,
                t!("settings.connect_timeout").into_owned(),
                t!(
                    "settings.seconds",
                    value = config.download_connect_timeout_secs
                )
                .into_owned(),
            ),
            (
                Row::ReadTimeout,
                t!("settings.read_timeout").into_owned(),
                t!(
                    "settings.seconds",
                    value = config.download_read_timeout_secs
                )
                .into_owned(),
            ),
            (
                Row::RetryAttempts,
                t!("settings.retry_attempts").into_owned(),
                config.download_retry_attempts.to_string(),
            ),
            (
                Row::RetryInitialBackoff,
                t!("settings.retry_initial_backoff").into_owned(),
                t!(
                    "settings.milliseconds",
                    value = config.download_retry_initial_backoff_ms
                )
                .into_owned(),
            ),
            (
                Row::RetryMaxBackoff,
                t!("settings.retry_max_backoff").into_owned(),
                t!(
                    "settings.milliseconds",
                    value = config.download_retry_max_backoff_ms
                )
                .into_owned(),
            ),
        ];

        let mut rows = Vec::with_capacity(ROWS.len());
        rows.push(pane::stepper_row(
            Row::Mirror.index(),
            self.selection.index(),
            &t!("settings.mirror_source"),
            &mirror_label,
            theme,
        ));
        for (row, label, value) in &numeric_values {
            rows.push(pane::stepper_row(
                row.index(),
                self.selection.index(),
                label,
                value,
                theme,
            ));
        }
        let proxy = self
            .edit
            .as_ref()
            .filter(|(row, _)| *row == Row::Proxy)
            .map(|(_, edit)| edit.cursor_display())
            .unwrap_or_else(|| {
                config
                    .proxy_url
                    .clone()
                    .unwrap_or_else(|| t!("common.automatic").into_owned())
            });
        rows.push(pane::row(
            Row::Proxy.index(),
            self.selection.index(),
            &t!("settings.proxy_url"),
            proxy,
            theme,
        ));

        pane::render_rows(frame, areas.body, rows, &mut self.selection, theme);
        let offset = self.selection.offset();
        pane::register_stepper(
            areas.body,
            offset,
            Row::Mirror.index(),
            &mirror_label,
            theme,
            &mut self.steppers,
            |part| (Row::Mirror.index(), part),
        );
        for (row, _, value) in &numeric_values {
            pane::register_stepper(
                areas.body,
                offset,
                row.index(),
                value,
                theme,
                &mut self.steppers,
                |part| (row.index(), part),
            );
        }
    }

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent {
        if self.edit.is_some() {
            return self.on_edit_input(ctx, input);
        }
        if let InputEvent::Mouse(mouse) = input
            && matches!(mouse.kind, MouseKind::Click | MouseKind::DoubleClick)
            && let Some(hit) = self.steppers.hit_mouse_copied(mouse)
        {
            self.selection.select(Some(hit.id.0));
            match (Row::from_index(hit.id.0), hit.id.1) {
                (Some(row), StepPart::Decrement) => self.adjust(ctx, row, false),
                (Some(row), StepPart::Value | StepPart::Increment) => self.adjust(ctx, row, true),
                (None, _) => {}
            }
            return PaneEvent::Handled;
        }

        match self.selection.handle_input(&input) {
            ListAction::Activate(_) => {
                if let Some(row) = Row::from_index(self.selection.index()) {
                    if row.is_text_row() {
                        self.start_edit(ctx, row);
                    } else {
                        self.adjust(ctx, row, true);
                    }
                }
                return PaneEvent::Handled;
            }
            ListAction::Changed => return PaneEvent::Handled,
            ListAction::Ignored => {}
        }

        let Some(key) = input.key() else {
            return PaneEvent::Ignored;
        };
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return PaneEvent::Ignored;
        }
        let Some(row) = Row::from_index(self.selection.index()) else {
            return PaneEvent::Ignored;
        };
        match key.code {
            KeyCode::Enter | KeyCode::Char('e' | 'E') if row.is_text_row() => {
                self.start_edit(ctx, row);
                PaneEvent::Handled
            }
            KeyCode::Right if !row.is_text_row() => {
                self.adjust(ctx, row, true);
                PaneEvent::Handled
            }
            KeyCode::Left if !row.is_text_row() => {
                self.adjust(ctx, row, false);
                PaneEvent::Handled
            }
            KeyCode::Char('o' | 'O') if row == Row::Mirror => {
                self.open_mirrors_folder(ctx);
                PaneEvent::Handled
            }
            KeyCode::Char('r' | 'R') if row == Row::Mirror => {
                self.reload_mirrors(ctx);
                PaneEvent::Handled
            }
            _ => PaneEvent::Ignored,
        }
    }

    fn hints(&self) -> Vec<KeyHint> {
        if self.edit.is_some() {
            return pane::edit_hints();
        }
        let row = Row::from_index(self.selection.index());
        let hint = match row {
            Some(r) if r.is_text_row() => RowHint::Input,
            _ => RowHint::Edit,
        };
        let mut hints = pane::row_hints(hint);
        if row == Some(Row::Mirror) {
            hints.push(KeyHint::new(
                KeyChord::char('o'),
                t!("settings.mirror_open_folder"),
            ));
            hints.push(KeyHint::new(KeyChord::char('r'), t!("common.refresh")));
        }
        hints
    }

    fn is_modal(&self) -> bool {
        self.edit.is_some()
    }

    fn status(&self, ctx: &Services, theme: Theme) -> Option<Line<'static>> {
        if let Some(error) = pane::error_status(self.error.as_ref(), theme) {
            return Some(error);
        }
        if self.edit.is_some() {
            return Some(pane::edit_status(theme));
        }
        if Row::from_index(self.selection.index()) == Some(Row::Mirror) {
            let config = ctx.config().snapshot();
            if let Some(id) = &config.mirror {
                if let Some(profile) = ctx.config().active_mirror() {
                    return Some(Line::styled(
                        t!(
                            "settings.mirror_active_path",
                            path = profile.path.display().to_string()
                        ),
                        Style::new().fg(theme.text_dim),
                    ));
                }
                return Some(Line::styled(
                    t!("settings.mirror_missing", id = id.as_str()),
                    Style::new().fg(theme.warning),
                ));
            }
            return Some(Line::styled(
                t!("settings.mirror_help"),
                Style::new().fg(theme.text_dim),
            ));
        }
        None
    }
}

impl DownloadsPane {
    fn reload_mirrors(&mut self, ctx: &Services) {
        match ctx.reload_mirrors() {
            Ok(()) => self.error = None,
            Err(error) => self.error = Some(error),
        }
    }

    fn open_mirrors_folder(&mut self, ctx: &Services) {
        let dir = mirrors::user_mirrors_dir(&ctx.config().snapshot().storage_root);
        if let Err(error) = fs::create_dir_all(&dir) {
            self.error = Some(error.to_string());
        } else if let Err(error) = open_path(&dir) {
            self.error = Some(error);
        } else {
            self.error = None;
        }
    }

    fn start_edit(&mut self, ctx: &Services, row: Row) {
        let config = ctx.config().snapshot();
        let initial = match row {
            Row::Proxy => config.proxy_url.unwrap_or_default(),
            _ => return,
        };
        self.edit = Some((row, TextEdit::new(initial)));
        self.error = None;
    }

    fn on_edit_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent {
        if let InputEvent::Mouse(mouse) = input {
            if matches!(mouse.kind, MouseKind::Click | MouseKind::RightClick)
                && let Some((row, _)) = &self.edit
                && self.selection.row_at(mouse.column, mouse.row) != Some(row.index())
            {
                self.edit = None;
                self.error = None;
            }
            return PaneEvent::Handled;
        }
        let event = self
            .edit
            .as_mut()
            .map(|(_, edit)| edit.handle_input(&input))
            .unwrap_or(EditEvent::Unhandled);
        match event {
            EditEvent::Submit => {
                let Some((row, edit)) = self.edit.take() else {
                    return PaneEvent::Handled;
                };
                let value = edit.input().trim();
                let mut config = ctx.config().snapshot();
                if row == Row::Proxy {
                    config.proxy_url = (!value.is_empty()).then(|| value.to_owned());
                }
                match ctx.update_config(config) {
                    Ok(()) => self.error = None,
                    Err(error) => {
                        self.error = Some(error);
                        self.edit = Some((row, edit));
                    }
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

    fn adjust(&mut self, ctx: &Services, row: Row, forward: bool) {
        let mut config = ctx.config().snapshot();
        match row {
            Row::Mirror => {
                let mirrors = ctx.config().mirrors();
                let mut options: Vec<Option<String>> = vec![None];
                options.extend(mirrors.iter().map(|p| Some(p.id.clone())));
                if options.len() == 1 {
                    // No external mirrors installed; clear any missing ID back to Official.
                    if config.mirror.is_none() {
                        return;
                    }
                    config.mirror = None;
                } else {
                    let current_pos = options
                        .iter()
                        .position(|opt| *opt == config.mirror)
                        .unwrap_or(0);
                    let next_pos = if forward {
                        (current_pos + 1) % options.len()
                    } else {
                        (current_pos + options.len() - 1) % options.len()
                    };
                    config.mirror = options[next_pos].clone();
                }
            }
            Row::Parallelism => {
                config.download_parallelism = step(
                    config.download_parallelism,
                    MIN_PARALLELISM,
                    MAX_PARALLELISM,
                    1,
                    forward,
                );
            }
            Row::ConnectTimeout => {
                config.download_connect_timeout_secs =
                    step(config.download_connect_timeout_secs, 1, 120, 5, forward);
            }
            Row::ReadTimeout => {
                config.download_read_timeout_secs =
                    step(config.download_read_timeout_secs, 5, 600, 5, forward);
            }
            Row::RetryAttempts => {
                config.download_retry_attempts =
                    step(config.download_retry_attempts, 1, 20, 1, forward);
            }
            Row::RetryInitialBackoff => {
                config.download_retry_initial_backoff_ms = step(
                    config.download_retry_initial_backoff_ms,
                    100,
                    10_000,
                    250,
                    forward,
                );
            }
            Row::RetryMaxBackoff => {
                config.download_retry_max_backoff_ms = step(
                    config.download_retry_max_backoff_ms,
                    1_000,
                    60_000,
                    1_000,
                    forward,
                );
            }
            Row::Proxy => {}
        }
        match ctx.update_config(config) {
            Ok(()) => self.error = None,
            Err(error) => self.error = Some(error),
        }
    }
}

fn mirror_label(config: &crate::app::config::LauncherConfig, mirrors: &[MirrorProfile]) -> String {
    match &config.mirror {
        None => {
            if config.origin_overrides.is_empty() {
                t!("settings.mirror_official").into_owned()
            } else {
                format!(
                    "{} (+{})",
                    t!("settings.mirror_official"),
                    config.origin_overrides.len()
                )
            }
        }
        Some(id) => match mirrors.iter().find(|p| &p.id == id) {
            Some(profile) => profile.name.clone(),
            None => t!("settings.mirror_missing_badge", id = id.as_str()).into_owned(),
        },
    }
}

fn step<T>(current: T, minimum: T, maximum: T, amount: T, forward: bool) -> T
where
    T: Copy + Ord + std::ops::Add<Output = T> + std::ops::Sub<Output = T>,
{
    let current = current.clamp(minimum, maximum);
    if forward {
        (current + amount).min(maximum)
    } else if current <= minimum + amount {
        minimum
    } else {
        (current - amount).max(minimum)
    }
}
