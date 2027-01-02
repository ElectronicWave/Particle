use std::borrow::Cow;

use ratail::{InputEvent, KeyHint, MouseKind};
use ratatui::crossterm::event::KeyCode;
use ratatui::{Frame, text::Line};

use crate::app::config::validate_launch_config;
use crate::services::Services;
use crate::t;
use crate::theme::Theme;
use crate::widgets::{
    list::{ClickActivation, ListAction, ListSelection},
    text_edit::{EditEvent, TextEdit},
};

use super::pane::{self, PaneAreas, PaneEvent, RowHint, SettingsPane};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum Field {
    HeapMin = 0,
    HeapMax = 1,
    WindowSize = 2,
    ExtraJvm = 3,
    ExtraGame = 4,
    QuickPlayServer = 5,
    QuickPlayWorld = 6,
    QuickPlayRealm = 7,
}

const FIELDS: [Field; 8] = [
    Field::HeapMin,
    Field::HeapMax,
    Field::WindowSize,
    Field::ExtraJvm,
    Field::ExtraGame,
    Field::QuickPlayServer,
    Field::QuickPlayWorld,
    Field::QuickPlayRealm,
];

impl Field {
    const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug)]
pub(super) struct LaunchPane {
    selected: ListSelection,
    edit: Option<(Field, TextEdit)>,
    error: Option<String>,
}

impl Default for LaunchPane {
    fn default() -> Self {
        Self {
            selected: ListSelection::clamp().with_click_activation(ClickActivation::Single),
            edit: None,
            error: None,
        }
    }
}

impl SettingsPane for LaunchPane {
    fn title(&self) -> Cow<'static, str> {
        t!("settings.tab_launch")
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, areas: PaneAreas, theme: Theme) {
        let config = ctx.config().snapshot();
        let rows = FIELDS
            .into_iter()
            .map(|field| {
                let (value, label) = match field {
                    Field::HeapMin => (
                        config
                            .heap_min_mb
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| t!("common.automatic").into_owned()),
                        t!("settings.heap_min"),
                    ),
                    Field::HeapMax => (
                        config
                            .heap_max_mb
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| t!("common.automatic").into_owned()),
                        t!("settings.heap_max"),
                    ),
                    Field::WindowSize => (
                        match (config.window_width, config.window_height) {
                            (Some(width), Some(height)) => format!("{width}x{height}"),
                            _ => t!("common.automatic").into_owned(),
                        },
                        t!("settings.window_size"),
                    ),
                    Field::ExtraJvm => (
                        display_arguments(&config.extra_jvm_arguments),
                        t!("settings.extra_jvm"),
                    ),
                    Field::ExtraGame => (
                        display_arguments(&config.extra_game_arguments),
                        t!("settings.extra_game"),
                    ),
                    Field::QuickPlayServer => (
                        config.quick_play_server.clone().unwrap_or_default(),
                        t!("settings.quick_play_server"),
                    ),
                    Field::QuickPlayWorld => (
                        config.quick_play_world.clone().unwrap_or_default(),
                        t!("settings.quick_play_world"),
                    ),
                    Field::QuickPlayRealm => (
                        config.quick_play_realm.clone().unwrap_or_default(),
                        t!("settings.quick_play_realm"),
                    ),
                };
                let value = self
                    .edit
                    .as_ref()
                    .filter(|(editing, _)| *editing == field)
                    .map(|(_, edit)| edit.cursor_display())
                    .unwrap_or(value);
                pane::row(field.index(), self.selected.index(), &label, value, theme)
            })
            .collect();
        pane::render_rows(frame, areas.body, rows, &mut self.selected, theme);
    }

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent {
        if self.edit.is_some() {
            return self.on_edit_input(ctx, input);
        }
        match self.selected.handle_input(&input) {
            ListAction::Changed => return PaneEvent::Handled,
            ListAction::Activate(_) => {
                self.start_edit(ctx);
                return PaneEvent::Handled;
            }
            ListAction::Ignored => {}
        }
        if let Some(key) = input.key()
            && matches!(key.code, KeyCode::Char('e' | 'E') | KeyCode::Enter)
        {
            self.start_edit(ctx);
            return PaneEvent::Handled;
        }
        PaneEvent::Ignored
    }

    fn hints(&self) -> Vec<KeyHint> {
        if self.edit.is_some() {
            pane::edit_hints()
        } else {
            pane::row_hints(RowHint::Input)
        }
    }

    fn is_modal(&self) -> bool {
        self.edit.is_some()
    }

    fn status(&self, _ctx: &Services, theme: Theme) -> Option<Line<'static>> {
        if let Some(error) = pane::error_status(self.error.as_ref(), theme) {
            return Some(error);
        }
        if self.edit.is_some() {
            return Some(pane::edit_status(theme));
        }
        None
    }
}

impl LaunchPane {
    fn start_edit(&mut self, ctx: &Services) {
        let Some(field) = FIELDS.get(self.selected.index()).copied() else {
            return;
        };
        let config = ctx.config().snapshot();
        let value = match field {
            Field::HeapMin => config
                .heap_min_mb
                .map(|value| value.to_string())
                .unwrap_or_default(),
            Field::HeapMax => config
                .heap_max_mb
                .map(|value| value.to_string())
                .unwrap_or_default(),
            Field::WindowSize => match (config.window_width, config.window_height) {
                (Some(width), Some(height)) => format!("{width}x{height}"),
                _ => String::new(),
            },
            Field::ExtraJvm => display_arguments(&config.extra_jvm_arguments),
            Field::ExtraGame => display_arguments(&config.extra_game_arguments),
            Field::QuickPlayServer => config.quick_play_server.clone().unwrap_or_default(),
            Field::QuickPlayWorld => config.quick_play_world.clone().unwrap_or_default(),
            Field::QuickPlayRealm => config.quick_play_realm.clone().unwrap_or_default(),
        };
        self.error = None;
        self.edit = Some((field, TextEdit::new(value)));
    }

    fn on_edit_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent {
        if let InputEvent::Mouse(mouse) = input {
            if matches!(mouse.kind, MouseKind::Click | MouseKind::RightClick)
                && let Some((field, _)) = &self.edit
                && self.selected.row_at(mouse.column, mouse.row) != Some(field.index())
            {
                self.edit = None;
                self.error = None;
            }
            return PaneEvent::Handled;
        }
        let event = match self.edit.as_mut() {
            Some((_, edit)) => edit.handle_input(&input),
            None => return PaneEvent::Ignored,
        };
        match event {
            EditEvent::Submit => {
                let Some((field, edit)) = self.edit.take() else {
                    return PaneEvent::Handled;
                };
                match self.apply(ctx, field, edit.input()) {
                    Ok(()) => self.error = None,
                    Err(error) => {
                        self.error = Some(error);
                        self.edit = Some((field, edit));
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

    fn apply(&self, ctx: &Services, field: Field, value: &str) -> Result<(), String> {
        let mut config = ctx.config().snapshot();
        match field {
            Field::HeapMin => config.heap_min_mb = parse_positive_optional(value)?,
            Field::HeapMax => config.heap_max_mb = parse_positive_optional(value)?,
            Field::WindowSize => {
                (config.window_width, config.window_height) = parse_window_size(value)?;
            }
            Field::ExtraJvm => config.extra_jvm_arguments = split_arguments(value),
            Field::ExtraGame => config.extra_game_arguments = split_arguments(value),
            Field::QuickPlayServer => config.quick_play_server = optional_text(value),
            Field::QuickPlayWorld => config.quick_play_world = optional_text(value),
            Field::QuickPlayRealm => config.quick_play_realm = optional_text(value),
        }
        validate_launch_config(&config).map_err(|error| format!("{error:#}"))?;
        ctx.update_config(config)
    }
}

pub(crate) fn display_arguments(arguments: &[String]) -> String {
    arguments
        .iter()
        .map(|argument| {
            if argument
                .chars()
                .any(|character| character.is_whitespace() || matches!(character, '\"' | '\''))
            {
                format!(
                    "\"{}\"",
                    argument.replace('\\', "\\\\").replace('"', "\\\"")
                )
            } else {
                argument.clone()
            }
        })
        .collect::<Vec<String>>()
        .join(" ")
}

pub(crate) fn split_arguments(value: &str) -> Vec<String> {
    #[derive(Clone, Copy)]
    enum Quote {
        None,
        Single,
        Double,
    }

    let mut arguments = Vec::new();
    let mut current = String::new();
    let mut quote = Quote::None;
    let mut escaped = false;

    for character in value.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        if matches!(quote, Quote::Double) && character == '\\' {
            escaped = true;
            continue;
        }
        match (quote, character) {
            (Quote::None, '\'') => quote = Quote::Single,
            (Quote::None, '\"') => quote = Quote::Double,
            (Quote::Single, '\'') => quote = Quote::None,
            (Quote::Double, '\"') => quote = Quote::None,
            (Quote::None, character) if character.is_whitespace() => {
                if !current.is_empty() {
                    arguments.push(std::mem::take(&mut current));
                }
            }
            (_, character) => current.push(character),
        }
    }
    if escaped {
        current.push('\\');
    }
    if !current.is_empty() {
        arguments.push(current);
    }
    arguments
}

pub(crate) fn optional_text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

pub(crate) fn parse_positive_optional<T>(value: &str) -> Result<Option<T>, String>
where
    T: std::str::FromStr + Default + PartialEq,
{
    if value.trim().is_empty() {
        return Ok(None);
    }
    let parsed = value
        .trim()
        .parse()
        .map_err(|_| t!("settings.invalid_number").into_owned())?;
    if parsed == T::default() {
        return Err(t!("settings.positive_number").into_owned());
    }
    Ok(Some(parsed))
}

pub(crate) fn parse_window_size(value: &str) -> Result<(Option<u32>, Option<u32>), String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok((None, None));
    }
    let Some((width, height)) = value.split_once(['x', 'X']) else {
        return Err(t!("settings.invalid_window_size").into_owned());
    };
    let width = width
        .trim()
        .parse::<u32>()
        .map_err(|_| t!("settings.invalid_window_size").into_owned())?;
    let height = height
        .trim()
        .parse::<u32>()
        .map_err(|_| t!("settings.invalid_window_size").into_owned())?;
    if width == 0 || height == 0 {
        return Err(t!("settings.positive_number").into_owned());
    }
    Ok((Some(width), Some(height)))
}
