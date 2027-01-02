use std::{borrow::Cow, path::PathBuf};

use ratail::{Context as _, HitMap, InputEvent, KeyHint, Modal, ModalOutcome, MouseKind};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    text::Line,
};

use crate::app::config::LauncherConfig;
use crate::i18n;
use crate::services::Services;
use crate::t;
use crate::theme::Theme;
use crate::widgets::{
    confirm::Confirmation,
    cycle::Cycle,
    dropdown::Dropdown,
    filepicker::{FilePicker, FilePickerMode, FilePickerOptions},
    list::{ClickActivation, ListAction, ListSelection},
    stepper::StepPart,
    text_edit::{EditEvent, TextEdit},
};

use super::pane::{self, PaneAreas, PaneEvent, RowHint, SettingsPane};

#[derive(Debug)]
pub(super) struct GeneralPane {
    selected: ListSelection,
    edit: Option<TextEdit>,
    language: Option<Dropdown<String>>,
    picker: Option<FilePicker>,
    confirm_third_party: Option<Confirmation<()>>,
    steppers: HitMap<(usize, StepPart)>,
    error: Option<String>,
}

impl Default for GeneralPane {
    fn default() -> Self {
        Self {
            selected: ListSelection::clamp().with_click_activation(ClickActivation::Single),
            edit: None,
            language: None,
            picker: None,
            confirm_third_party: None,
            steppers: HitMap::new(),
            error: None,
        }
    }
}

impl SettingsPane for GeneralPane {
    fn title(&self) -> Cow<'static, str> {
        t!("settings.tab_general")
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, areas: PaneAreas, theme: Theme) {
        self.steppers.clear();
        let config = ctx.config().snapshot();
        let language_name = current_language_name();
        let storage_root = self
            .edit
            .as_ref()
            .map(TextEdit::cursor_display)
            .unwrap_or_else(|| config.storage_root.display().to_string());
        let third_party = if config.allow_third_party_auth {
            t!("common.enabled").into_owned()
        } else {
            t!("common.disabled").into_owned()
        };
        let rows = vec![
            pane::stepper_row(
                0,
                self.selected.index(),
                &t!("settings.language"),
                &language_name,
                theme,
            ),
            pane::row(
                1,
                self.selected.index(),
                &t!("settings.storage_root"),
                storage_root,
                theme,
            ),
            pane::stepper_row(
                2,
                self.selected.index(),
                &t!("settings.third_party_auth"),
                &third_party,
                theme,
            ),
        ];
        pane::render_rows(frame, areas.body, rows, &mut self.selected, theme);
        let offset = self.selected.offset();
        pane::register_stepper(
            areas.body,
            offset,
            0,
            &language_name,
            theme,
            &mut self.steppers,
            |part| (0, part),
        );
        pane::register_stepper(
            areas.body,
            offset,
            2,
            &third_party,
            theme,
            &mut self.steppers,
            |part| (2, part),
        );
        let anchor = pane::row_anchor(areas.body, offset, self.selected.index());
        if let Some(popup) = &mut self.language {
            popup.set_anchor(anchor);
            popup.render(ctx, frame, areas.full);
        }
        if let Some(popup) = &mut self.picker {
            popup.render(ctx, frame, areas.full);
        }
        if let Some(popup) = &mut self.confirm_third_party {
            popup.render(ctx, frame, areas.full);
        }
    }

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent {
        if let Some(popup) = &mut self.confirm_third_party {
            return match popup.on_input(ctx, input) {
                ModalOutcome::Ignored => PaneEvent::Ignored,
                ModalOutcome::Handled => PaneEvent::Handled,
                ModalOutcome::Cancelled => {
                    self.confirm_third_party = None;
                    PaneEvent::Handled
                }
                ModalOutcome::Completed(()) => {
                    self.confirm_third_party = None;
                    let mut config = ctx.config().snapshot();
                    config.allow_third_party_auth = true;
                    self.apply(ctx, config);
                    PaneEvent::Handled
                }
            };
        }

        if let Some(popup) = &mut self.language {
            return match popup.on_input(ctx, input) {
                ModalOutcome::Ignored => PaneEvent::Ignored,
                ModalOutcome::Handled => PaneEvent::Handled,
                ModalOutcome::Cancelled => {
                    self.language = None;
                    PaneEvent::Handled
                }
                ModalOutcome::Completed(code) => {
                    self.language = None;
                    self.select_language(ctx, code);
                    PaneEvent::Handled
                }
            };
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
                    self.set_storage_root(ctx, path);
                    PaneEvent::Handled
                }
            };
        }

        if self.edit.is_some() {
            return self.on_edit_input(ctx, input);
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
                (0, StepPart::Value) => self.open_language(),
                (2, _) => self.toggle_third_party_auth(ctx),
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
            KeyCode::Char('e' | 'E')
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if self.selected.index() == 1 {
                    self.start_path_edit(&ctx.config().snapshot());
                    PaneEvent::Handled
                } else {
                    PaneEvent::Ignored
                }
            }
            KeyCode::Left => {
                self.adjust(ctx, false);
                PaneEvent::Handled
            }
            KeyCode::Right => {
                self.adjust(ctx, true);
                PaneEvent::Handled
            }
            _ => PaneEvent::Ignored,
        }
    }

    fn hints(&self) -> Vec<KeyHint> {
        if let Some(popup) = &self.confirm_third_party {
            return popup.keybindings();
        }
        if let Some(popup) = &self.language {
            return popup.keybindings();
        }
        if let Some(popup) = &self.picker {
            return popup.keybindings();
        }
        if self.edit.is_some() {
            return pane::edit_hints();
        }
        pane::row_hints(self.row_hint())
    }

    fn is_modal(&self) -> bool {
        self.confirm_third_party.is_some()
            || self.language.is_some()
            || self.picker.is_some()
            || self.edit.is_some()
    }

    fn status(&self, _ctx: &Services, theme: Theme) -> Option<Line<'static>> {
        if let Some(error) = pane::error_status(self.error.as_ref(), theme) {
            return Some(error);
        }
        if self.edit.is_some() {
            return Some(pane::edit_status(theme));
        }
        if self.selected.index() == 2 {
            return Some(Line::styled(
                t!("settings.third_party_auth_help"),
                ratatui::style::Style::new().fg(theme.text_dim),
            ));
        }
        None
    }
}

impl GeneralPane {
    fn activate(&mut self, ctx: &Services) {
        match self.selected.index() {
            0 => self.open_language(),
            1 => self.open_picker(ctx.config().snapshot().storage_root),
            2 => self.toggle_third_party_auth(ctx),
            _ => {}
        }
    }

    fn toggle_third_party_auth(&mut self, ctx: &Services) {
        let mut config = ctx.config().snapshot();
        if config.allow_third_party_auth {
            config.allow_third_party_auth = false;
            self.apply(ctx, config);
        } else {
            self.confirm_third_party = Some(Confirmation::open_with_action(
                t!("settings.third_party_confirm"),
                t!("common.enable"),
                (),
            ));
        }
    }

    fn adjust(&mut self, ctx: &Services, forward: bool) {
        match self.selected.index() {
            0 => {
                let locales = i18n::available_locales();
                let codes = locales
                    .iter()
                    .map(|locale| locale.code.clone())
                    .collect::<Vec<String>>();
                let current = i18n::current_locale();
                if let Some(code) = Cycle::new(&codes).step(&current, forward) {
                    self.select_language(ctx, code.clone());
                }
            }
            2 => self.toggle_third_party_auth(ctx),
            _ => {}
        }
    }

    fn open_language(&mut self) {
        let locales = i18n::available_locales();
        let current = i18n::current_locale();
        let selected = locales
            .iter()
            .position(|locale| locale.code == current)
            .unwrap_or(0);
        let options = locales
            .into_iter()
            .map(|locale| (locale.name, locale.code))
            .collect::<Vec<(String, String)>>();
        self.language = Some(Dropdown::open(
            t!("settings.language_picker"),
            options,
            selected,
        ));
    }

    fn open_picker(&mut self, start: PathBuf) {
        self.picker = Some(FilePicker::open(
            FilePickerOptions {
                cwd: start,
                preferred_extensions: Vec::new(),
            },
            FilePickerMode::Directory,
            t!("settings.pick_directory"),
        ));
    }

    fn start_path_edit(&mut self, config: &LauncherConfig) {
        self.error = None;
        self.edit = Some(TextEdit::new(config.storage_root.display().to_string()));
    }

    fn on_edit_input(&mut self, ctx: &Services, input: InputEvent) -> PaneEvent {
        if let InputEvent::Mouse(mouse) = input {
            if matches!(mouse.kind, MouseKind::Click | MouseKind::RightClick)
                && self.selected.row_at(mouse.column, mouse.row) != Some(1)
            {
                self.edit = None;
                self.error = None;
            }
            return PaneEvent::Handled;
        }

        let event = match self.edit.as_mut() {
            Some(edit) => edit.handle_input(&input),
            None => return PaneEvent::Ignored,
        };

        match event {
            EditEvent::Submit => {
                let Some(edit) = self.edit.take() else {
                    return PaneEvent::Handled;
                };
                let value = edit.input().trim();
                if value.is_empty() {
                    self.error = Some(t!("settings.path_empty").into_owned());
                    self.edit = Some(edit);
                    return PaneEvent::Handled;
                }

                let mut config = ctx.config().snapshot();
                config.storage_root = PathBuf::from(value);
                if let Err(error) = ctx.update_config(config) {
                    self.error = Some(error);
                    self.edit = Some(edit);
                } else {
                    self.error = None;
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

    fn select_language(&mut self, ctx: &Services, code: String) {
        if let Err(error) = i18n::set_locale(&code) {
            self.error = Some(format!("{error:#}"));
            return;
        }

        let mut config = ctx.config().snapshot();
        config.language = Some(i18n::current_locale());
        ctx.redraw().trigger();
        self.apply(ctx, config);
    }

    fn set_storage_root(&mut self, ctx: &Services, path: PathBuf) {
        let mut config = ctx.config().snapshot();
        config.storage_root = path;
        self.apply(ctx, config);
    }

    fn apply(&mut self, ctx: &Services, config: LauncherConfig) {
        match ctx.update_config(config) {
            Ok(()) => self.error = None,
            Err(error) => self.error = Some(error),
        }
    }

    fn row_hint(&self) -> RowHint {
        match self.selected.index() {
            0 => RowHint::Select,
            1 => RowHint::Browse,
            _ => RowHint::Toggle,
        }
    }
}

fn current_language_name() -> String {
    let current = i18n::current_locale();
    i18n::available_locales()
        .iter()
        .find(|locale| locale.code == current)
        .map(|locale| locale.name.clone())
        .unwrap_or(current)
}
