use std::borrow::Cow;

use ratail::{HitMap, InputEvent, KeyHint, MouseKind};
use ratatui::{Frame, crossterm::event::KeyCode, text::Line};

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
    Parallelism = 0,
    ConnectTimeout = 1,
    ReadTimeout = 2,
    RetryAttempts = 3,
    RetryInitialBackoff = 4,
    RetryMaxBackoff = 5,
    Proxy = 6,
}

const ROWS: [Row; 7] = [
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
}

#[derive(Debug)]
pub(super) struct DownloadsPane {
    selection: ListSelection,
    steppers: HitMap<(usize, StepPart)>,
    edit: Option<TextEdit>,
    error: Option<String>,
}

impl Default for DownloadsPane {
    fn default() -> Self {
        Self {
            selection: ListSelection::clamp().with_click_activation(ClickActivation::SingleClick),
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

    fn render(&mut self, ctx: &Services, frame: &mut Frame, areas: PaneAreas, theme: Theme) {
        self.steppers.clear();
        let config = ctx.config().snapshot();
        let values = [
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
        let mut rows = values
            .iter()
            .map(|(row, label, value)| {
                pane::stepper_row(row.index(), self.selection.index(), label, value, theme)
            })
            .collect::<Vec<Line>>();
        let proxy = self
            .edit
            .as_ref()
            .map(|edit| edit.cursor_display())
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
        for (row, _, value) in &values {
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
        if let InputEvent::Mouse(mouse) = input {
            if matches!(mouse.kind, MouseKind::Click | MouseKind::DoubleClick)
                && let Some(hit) = self.steppers.hit_mouse_copied(mouse)
            {
                match (Row::from_index(hit.id.0), hit.id.1) {
                    (Some(row), StepPart::Decrement) => self.adjust(ctx, row, false),
                    (Some(row), StepPart::Value | StepPart::Increment) => {
                        self.adjust(ctx, row, true)
                    }
                    (None, _) => {}
                }
                return PaneEvent::Handled;
            }
            if self.selection.row_at(mouse.column, mouse.row).is_some() {
                match mouse.kind {
                    MouseKind::ScrollUp => {
                        if let Some(row) = Row::from_index(self.selection.index())
                            && row != Row::Proxy
                        {
                            self.adjust(ctx, row, true);
                        }
                        return PaneEvent::Handled;
                    }
                    MouseKind::ScrollDown => {
                        if let Some(row) = Row::from_index(self.selection.index())
                            && row != Row::Proxy
                        {
                            self.adjust(ctx, row, false);
                        }
                        return PaneEvent::Handled;
                    }
                    _ => {}
                }
            }
        }

        match self.selection.handle_input(&input) {
            ListAction::Activate(_) => {
                if Row::from_index(self.selection.index()) == Some(Row::Proxy) {
                    self.start_edit(ctx);
                } else if let Some(row) = Row::from_index(self.selection.index()) {
                    self.adjust(ctx, row, true);
                }
                return PaneEvent::Handled;
            }
            ListAction::Changed => return PaneEvent::Handled,
            ListAction::Ignored => {}
        }

        let Some(key) = input.key() else {
            return PaneEvent::Ignored;
        };
        match key.code {
            KeyCode::Enter | KeyCode::Char('e' | 'E')
                if Row::from_index(self.selection.index()) == Some(Row::Proxy) =>
            {
                self.start_edit(ctx);
                PaneEvent::Handled
            }
            KeyCode::Right => {
                if Row::from_index(self.selection.index()) == Some(Row::Proxy) {
                    self.start_edit(ctx);
                } else if let Some(row) = Row::from_index(self.selection.index()) {
                    self.adjust(ctx, row, true);
                }
                PaneEvent::Handled
            }
            KeyCode::Left => {
                if Row::from_index(self.selection.index()) == Some(Row::Proxy) {
                    self.start_edit(ctx);
                } else if let Some(row) = Row::from_index(self.selection.index()) {
                    self.adjust(ctx, row, false);
                }
                PaneEvent::Handled
            }
            _ => PaneEvent::Ignored,
        }
    }

    fn hints(&self) -> Vec<KeyHint> {
        if self.edit.is_some() {
            pane::edit_hints()
        } else {
            pane::row_hints(RowHint::Edit)
        }
    }

    fn is_modal(&self) -> bool {
        self.edit.is_some()
    }

    fn status(&self, _ctx: &Services, theme: Theme) -> Option<Line<'static>> {
        if self.edit.is_some() {
            Some(pane::edit_status(theme))
        } else {
            pane::error_status(self.error.as_ref(), theme)
        }
    }
}

impl DownloadsPane {
    fn start_edit(&mut self, ctx: &Services) {
        self.edit = Some(TextEdit::new(
            ctx.config().snapshot().proxy_url.unwrap_or_default(),
        ));
        self.error = None;
    }

    fn on_edit_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent {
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
                let mut config = ctx.config().snapshot();
                config.proxy_url = (!value.is_empty()).then(|| value.to_owned());
                match ctx.update_config(config) {
                    Ok(()) => self.error = None,
                    Err(error) => {
                        self.error = Some(error);
                        self.edit = Some(edit);
                    }
                }
                PaneEvent::Handled
            }
            EditEvent::Cancel => {
                self.edit = None;
                self.error = None;
                PaneEvent::Handled
            }
            EditEvent::Changed => PaneEvent::Handled,
            EditEvent::Unhandled => PaneEvent::Ignored,
        }
    }

    fn adjust(&mut self, ctx: &Services, row: Row, forward: bool) {
        let mut config = ctx.config().snapshot();
        match row {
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
                    step(config.download_connect_timeout_secs, 1, 120, 1, forward);
            }
            Row::ReadTimeout => {
                config.download_read_timeout_secs =
                    step(config.download_read_timeout_secs, 1, 600, 1, forward);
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
                    100,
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
