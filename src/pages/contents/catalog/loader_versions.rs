use elemental::{
    core::minecraft::MinecraftVersionId,
    driver::{catalog::LoaderRelease, loader_version::LoaderVersionId},
    launcher::error::Error as LauncherError,
};
use ratail::{
    HitMap, InputEvent, KeyChord, KeyHint, MouseKind, NavAction, Page, PageEvent, SnapshotStatus,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    widgets::{List, ListItem},
};

use super::{CatalogRoute, LoaderSelection};
use crate::pages::content::{render_loading, render_message};
use crate::services::Services;
use crate::t;
use crate::theme::Theme;
use crate::widgets::{
    list::{ClickActivation, ListAction, ListSelection},
    text_edit::{EditEvent, TextEdit},
};

pub(super) struct LoaderVersionsPage {
    loaders: ListSelection,
    selected: Option<LoaderVersionId>,
    header_hits: HitMap<usize>,
    query: Option<TextEdit>,
}

impl Default for LoaderVersionsPage {
    fn default() -> Self {
        Self {
            loaders: ListSelection::clamp().with_click_activation(ClickActivation::ReselectClick),
            selected: None,
            header_hits: HitMap::new(),
            query: None,
        }
    }
}

impl Page<Services, CatalogRoute> for LoaderVersionsPage {
    fn init(&mut self, ctx: &Services, route: &CatalogRoute) {
        let CatalogRoute::LoaderVersions { driver, game, .. } = route else {
            return;
        };
        let driver = ctx.catalog().drivers()[*driver];
        if ctx
            .catalog()
            .loader_versions(driver, game)
            .snapshot()
            .view()
            .data
            .is_none()
        {
            ctx.catalog().load_loader_versions(driver, game.clone());
        }
    }

    fn on_input(
        &mut self,
        ctx: &Services,
        route: &CatalogRoute,
        input: InputEvent,
    ) -> PageEvent<CatalogRoute> {
        let CatalogRoute::LoaderVersions { driver, game, .. } = route else {
            return PageEvent::Ignored;
        };
        if let InputEvent::Mouse(mouse) = input
            && matches!(mouse.kind, MouseKind::Click | MouseKind::DoubleClick)
            && self.header_hits.hit_mouse_copied(mouse).is_some()
        {
            return PageEvent::Navigate(NavAction::Pop);
        }

        if let Some(query) = self.query.as_mut() {
            if let Some(key) = input.key()
                && key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                return PageEvent::Ignored;
            }
            match self.loaders.handle_input(&input) {
                ListAction::Changed => return PageEvent::Handled,
                ListAction::Activate(_) => return self.activate_selected(ctx, *driver, game),
                ListAction::Ignored => {}
            }
            return match query.handle_input(&input) {
                EditEvent::Changed => {
                    self.loaders.select(Some(0));
                    PageEvent::Handled
                }
                EditEvent::Submit => self.activate_selected(ctx, *driver, game),
                EditEvent::Cancel => {
                    self.query = None;
                    self.loaders.select(Some(0));
                    PageEvent::Handled
                }
                EditEvent::Unhandled => PageEvent::Ignored,
            };
        }

        if input == InputEvent::Key(KeyChord::plain(KeyCode::Esc)) {
            return PageEvent::Navigate(NavAction::Pop);
        }
        if input == InputEvent::Key(KeyChord::char('/')) {
            self.query = Some(TextEdit::new(String::new()));
            return PageEvent::Handled;
        }
        match self.loaders.handle_input(&input) {
            ListAction::Changed => PageEvent::Handled,
            ListAction::Activate(_) => self.activate_selected(ctx, *driver, game),
            ListAction::Ignored => PageEvent::Ignored,
        }
    }

    fn keybindings(&self, _route: &CatalogRoute) -> Vec<KeyHint> {
        if self.query.is_some() {
            super::filter_hints()
        } else {
            super::loader_hints()
        }
    }

    fn render(&mut self, ctx: &Services, route: &CatalogRoute, frame: &mut Frame, area: Rect) {
        self.header_hits.clear();
        let CatalogRoute::LoaderVersions { driver, game, .. } = route else {
            return;
        };
        let theme = ctx.ui().theme();
        let [header_area, query_area, body_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(u16::from(self.query.is_some())),
            Constraint::Fill(1),
        ])
        .areas(area);
        let suffix = t!("catalog.loader_versions");
        super::render_flow_breadcrumb(
            frame,
            header_area,
            &[game.as_ref(), suffix.as_ref()],
            theme,
            &mut self.header_hits,
        );
        if let Some(query) = &self.query {
            super::render_filter_bar(frame, query_area, query.cursor_display(), theme);
        }

        let snapshot = ctx
            .catalog()
            .loader_versions(ctx.catalog().drivers()[*driver], game)
            .snapshot();
        let view = snapshot.view();
        match (view.data, view.error) {
            (Some(data), Some(error)) => {
                let [error_area, list_area] =
                    Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(body_area);
                render_message(frame, error_area, &t!("common.error", error = error));
                self.render_list(data, frame, list_area, theme);
            }
            (Some(data), None) => self.render_list(data, frame, body_area, theme),
            (None, Some(error)) => render_message(frame, body_area, &loader_error_message(error)),
            (None, None) if view.status == SnapshotStatus::Cancelled => {
                render_message(frame, body_area, &t!("common.cancelled"))
            }
            (None, None) => render_loading(ctx, frame, body_area, &t!("common.loading")),
        }
    }
}

impl LoaderVersionsPage {
    fn activate_selected(
        &mut self,
        ctx: &Services,
        driver: usize,
        game: &MinecraftVersionId,
    ) -> PageEvent<CatalogRoute> {
        match self.selected_loader(ctx, driver, game) {
            Some(loader) => {
                self.selected = Some(loader.clone());
                let selection = LoaderSelection {
                    game: game.clone(),
                    loader: Some(loader),
                };
                PageEvent::Navigate(NavAction::Push(CatalogRoute::InstanceName {
                    driver,
                    selection,
                }))
            }
            None => PageEvent::Handled,
        }
    }

    fn matches_query(&self, id: &str) -> bool {
        match &self.query {
            Some(query) if !query.input().is_empty() => {
                id.to_lowercase().contains(&query.input().to_lowercase())
            }
            _ => true,
        }
    }

    fn render_list(&mut self, data: &[LoaderRelease], frame: &mut Frame, area: Rect, theme: Theme) {
        let filtered = data
            .iter()
            .filter(|release| self.matches_query(release.loader_version.as_str()))
            .collect::<Vec<&LoaderRelease>>();

        if filtered.is_empty() {
            self.loaders.clear_area();
            let message = if self.query.as_ref().is_some_and(|q| !q.input().is_empty()) {
                t!("common.no_matches")
            } else {
                t!("catalog.no_loader_versions")
            };
            render_message(frame, area, &message);
            return;
        }

        let items = filtered
            .iter()
            .map(|release| {
                let selected = self.selected.as_ref() == Some(&release.loader_version);
                let marker = if selected { "  ✓" } else { "" };
                ListItem::new(format!("{}{marker}", release.loader_version))
            })
            .collect::<Vec<ListItem>>();
        let list = List::new(items).highlight_style(theme.selection_style());

        self.loaders.set_area(area, filtered.len());
        frame.render_stateful_widget(list, area, self.loaders.state_mut());
    }

    fn selected_loader(
        &self,
        ctx: &Services,
        driver: usize,
        game: &MinecraftVersionId,
    ) -> Option<LoaderVersionId> {
        let snapshot = ctx
            .catalog()
            .loader_versions(ctx.catalog().drivers()[driver], game)
            .snapshot();
        let data = snapshot.view().data?;
        let filtered = data
            .iter()
            .filter(|release| self.matches_query(release.loader_version.as_str()))
            .collect::<Vec<&LoaderRelease>>();
        let selected = self.loaders.selected()?;

        filtered
            .get(selected)
            .map(|release| release.loader_version.clone())
    }
}

fn loader_error_message(error: &anyhow::Error) -> String {
    if matches!(
        error.downcast_ref::<LauncherError>(),
        Some(LauncherError::LoaderVersionsUnsupported { .. })
    ) {
        t!("catalog.unsupported_loader").into_owned()
    } else {
        t!("common.error", error = error).into_owned()
    }
}
