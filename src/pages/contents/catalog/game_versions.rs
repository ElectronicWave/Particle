use elemental::{
    core::minecraft::MinecraftVersionId,
    driver::{catalog::GameVersion, descriptors::VANILLA_DRIVER},
};
use ratail::{HitMap, InputEvent, KeyChord, KeyHint, NavAction, Page, PageEvent, SnapshotStatus};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    widgets::{List, ListItem},
};

use super::VersionFilter;
use super::{CatalogRoute, LoaderSelection};
use crate::pages::content::{render_message, render_snapshot};
use crate::services::Services;
use crate::t;
use crate::theme::Theme;
use crate::widgets::{
    list::{ClickActivation, ListAction, ListSelection},
    tabs::{TabHit, tab_mouse_target},
    text_edit::{EditEvent, TextEdit},
};

pub(super) struct GameVersionsPage {
    versions: ListSelection,
    filter_hits: HitMap<TabHit>,
    query: Option<TextEdit>,
}

impl Default for GameVersionsPage {
    fn default() -> Self {
        Self {
            versions: ListSelection::clamp().with_click_activation(ClickActivation::Reselect),
            filter_hits: HitMap::new(),
            query: None,
        }
    }
}

impl Page<Services, CatalogRoute> for GameVersionsPage {
    fn init(&mut self, ctx: &Services, route: &CatalogRoute) {
        self.ensure_loaded(ctx, route);
    }

    fn resume(&mut self, ctx: &Services, route: &CatalogRoute) {
        self.ensure_loaded(ctx, route);
    }

    fn on_input(
        &mut self,
        ctx: &Services,
        route: &CatalogRoute,
        input: InputEvent,
    ) -> PageEvent<CatalogRoute> {
        let CatalogRoute::GameVersions { driver, filter } = route else {
            return PageEvent::Ignored;
        };

        if let InputEvent::Mouse(mouse) = input {
            let current_index = VersionFilter::ORDER
                .iter()
                .position(|candidate| candidate == filter)
                .unwrap_or(0);
            if let Some(target) = tab_mouse_target(
                &self.filter_hits,
                mouse,
                current_index,
                VersionFilter::ORDER.len(),
            ) {
                let next_filter = VersionFilter::ORDER[target];
                return if next_filter == *filter {
                    PageEvent::Handled
                } else {
                    PageEvent::Navigate(NavAction::Reset(CatalogRoute::GameVersions {
                        driver: *driver,
                        filter: next_filter,
                    }))
                };
            }
        }

        if let Some(query) = self.query.as_mut() {
            match query.handle_input(&input) {
                EditEvent::Changed => {
                    self.versions.select(Some(0));
                    return PageEvent::Handled;
                }
                EditEvent::Moved => return PageEvent::Handled,
                EditEvent::Submit => return self.activate_selected(ctx, *driver, *filter),
                EditEvent::Cancel => {
                    self.query = None;
                    self.versions.select(Some(0));
                    return PageEvent::Handled;
                }
                EditEvent::Unhandled => {}
            }
            return match self.versions.handle_input(&input) {
                ListAction::Changed => PageEvent::Handled,
                ListAction::Activate(_) => self.activate_selected(ctx, *driver, *filter),
                ListAction::Ignored => PageEvent::Ignored,
            };
        }

        if input == InputEvent::Key(KeyChord::char('/')) {
            self.query = Some(TextEdit::new(String::new()));
            return PageEvent::Handled;
        }
        if let Some(key) = input.key()
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && key.code == KeyCode::Char('r')
        {
            if let Some(&driver_descriptor) = ctx.catalog().drivers().get(*driver) {
                ctx.catalog().refresh_versions(driver_descriptor);
            }
            return PageEvent::Handled;
        }

        match self.versions.handle_input(&input) {
            ListAction::Changed => PageEvent::Handled,
            ListAction::Activate(_) => self.activate_selected(ctx, *driver, *filter),
            ListAction::Ignored => PageEvent::Ignored,
        }
    }

    fn keybindings(&self, _route: &CatalogRoute) -> Vec<KeyHint> {
        if self.query.is_some() {
            super::filter_hints()
        } else {
            super::catalog_hints()
        }
    }

    fn render(&mut self, ctx: &Services, route: &CatalogRoute, frame: &mut Frame, area: Rect) {
        self.filter_hits.clear();
        let CatalogRoute::GameVersions { driver, filter } = route else {
            return;
        };
        let Some(&driver_descriptor) = ctx.catalog().drivers().get(*driver) else {
            render_message(frame, area, &t!("catalog.no_versions"));
            return;
        };
        let theme = ctx.ui().theme();
        let [filter_area, query_area, body_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(u16::from(self.query.is_some())),
            Constraint::Fill(1),
        ])
        .areas(area);
        super::render_filter_tabs(frame, filter_area, *filter, theme, &mut self.filter_hits);
        if let Some(query) = &self.query {
            super::render_filter_bar(frame, query_area, query, theme);
        }
        let snapshot = ctx.catalog().versions(driver_descriptor).snapshot();
        render_snapshot(
            ctx,
            &snapshot.view(),
            &t!("common.loading"),
            frame,
            body_area,
            |data, frame, area| self.render_list(data, frame, area, *filter, theme),
        );
    }
}

impl GameVersionsPage {
    fn ensure_loaded(&self, ctx: &Services, route: &CatalogRoute) {
        let CatalogRoute::GameVersions { driver, .. } = route else {
            return;
        };
        let Some(&driver_descriptor) = ctx.catalog().drivers().get(*driver) else {
            return;
        };
        let snapshot = ctx.catalog().versions(driver_descriptor).snapshot();
        let view = snapshot.view();
        if view.data.is_none() && view.error.is_none() && view.status == SnapshotStatus::Idle {
            ctx.catalog().load_versions(driver_descriptor);
        }
    }

    fn activate_selected(
        &self,
        ctx: &Services,
        driver: usize,
        filter: VersionFilter,
    ) -> PageEvent<CatalogRoute> {
        let Some(game) = self.selected_game(ctx, driver, filter) else {
            return PageEvent::Handled;
        };
        let Some(&driver_descriptor) = ctx.catalog().drivers().get(driver) else {
            return PageEvent::Handled;
        };
        if driver_descriptor == VANILLA_DRIVER {
            PageEvent::Navigate(NavAction::Push(CatalogRoute::InstanceName {
                driver,
                selection: LoaderSelection { game, loader: None },
            }))
        } else {
            ctx.catalog()
                .load_loader_versions(driver_descriptor, game.clone());
            PageEvent::Navigate(NavAction::Push(CatalogRoute::LoaderVersions {
                driver,
                game,
                filter,
            }))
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

    fn render_list(
        &mut self,
        data: &[GameVersion],
        frame: &mut Frame,
        area: Rect,
        filter: VersionFilter,
        theme: Theme,
    ) {
        let versions = data
            .iter()
            .filter(|version| filter.matches(version) && self.matches_query(version.id.as_str()))
            .collect::<Vec<&GameVersion>>();

        if versions.is_empty() {
            self.versions.clear_area();
            let message = if self.query.as_ref().is_some_and(|q| !q.input().is_empty()) {
                t!("common.no_matches")
            } else {
                match filter {
                    VersionFilter::All => t!("catalog.no_versions"),
                    _ => t!("catalog.no_channel_versions"),
                }
            };
            render_message(frame, area, &message);
            return;
        }

        let items = versions
            .iter()
            .map(|version| ListItem::new(version.id.to_string()))
            .collect::<Vec<ListItem>>();
        let list = List::new(items).highlight_style(theme.selection_style());

        self.versions.set_area(area, versions.len());
        frame.render_stateful_widget(list, area, self.versions.state_mut());
    }

    fn selected_game(
        &self,
        ctx: &Services,
        driver: usize,
        filter: VersionFilter,
    ) -> Option<MinecraftVersionId> {
        let &driver_descriptor = ctx.catalog().drivers().get(driver)?;
        let snapshot = ctx.catalog().versions(driver_descriptor).snapshot();
        let data = snapshot.view().data?;
        let versions = data
            .iter()
            .filter(|version| filter.matches(version) && self.matches_query(version.id.as_str()))
            .collect::<Vec<&GameVersion>>();
        let selected = self.versions.selected()?;

        versions.get(selected).map(|version| version.id.clone())
    }
}
