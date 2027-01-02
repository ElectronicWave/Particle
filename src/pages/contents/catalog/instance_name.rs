use ratail::{HitMap, InputEvent, KeyHint, MouseKind, NavAction, Page, PageEvent};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::filter::VersionFilter;
use super::{CatalogRoute, LoaderSelection};
use crate::app::config::validate_instance_name;
use crate::drivers as driver_display;
use crate::pages::route::ShellRoute;
use crate::services::Services;
use crate::t;
use crate::theme::Theme;
use crate::widgets::text_edit::{EditEvent, TextEdit};

pub(super) struct InstanceNamePage {
    driver: usize,
    selection: LoaderSelection,
    edit: TextEdit,
    error: Option<String>,
    header_hits: HitMap<usize>,
}

impl InstanceNamePage {
    pub(super) fn new(driver: usize, selection: LoaderSelection) -> Self {
        let input = default_instance_name(&selection);
        Self {
            driver,
            selection,
            edit: TextEdit::new(input),
            error: None,
            header_hits: HitMap::new(),
        }
    }

    fn start_install(&mut self, ctx: &Services) -> PageEvent<CatalogRoute> {
        let name = self.edit.input().trim().to_owned();
        if let Err(error) = validate_instance_name(&name) {
            self.error = Some(error.to_string());
            return PageEvent::Handled;
        }
        if ctx.install().is_installing(&name) {
            self.error = Some(t!("instances.busy", instance = name).into_owned());
            return PageEvent::Handled;
        }
        if ctx.launch().running_count(&name) > 0 {
            self.error = Some(t!("instances.already_running", instance = name).into_owned());
            return PageEvent::Handled;
        }
        let Some(&driver) = ctx.catalog().drivers().get(self.driver) else {
            self.error = Some(t!("catalog.no_versions").into_owned());
            return PageEvent::Handled;
        };
        ctx.install().start(
            name,
            driver,
            self.selection.game.clone(),
            self.selection.loader.clone(),
        );
        ctx.ui().navigate(ShellRoute::Downloads);
        PageEvent::Navigate(NavAction::Pop)
    }

    fn instance_exists(&self, ctx: &Services, name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        ctx.instances()
            .snapshot()
            .view()
            .data
            .is_some_and(|report| {
                report
                    .instances
                    .iter()
                    .any(|instance| instance.instance_name == name)
            })
    }
}

impl Page<Services, CatalogRoute> for InstanceNamePage {
    fn on_input(
        &mut self,
        ctx: &Services,
        _route: &CatalogRoute,
        input: InputEvent,
    ) -> PageEvent<CatalogRoute> {
        if let InputEvent::Mouse(mouse) = input {
            if matches!(mouse.kind, MouseKind::Click | MouseKind::DoubleClick)
                && let Some(hit) = self.header_hits.hit_mouse_copied(mouse)
            {
                return if self.selection.loader.is_some() && hit.id == 0 {
                    PageEvent::Navigate(NavAction::Reset(CatalogRoute::GameVersions {
                        driver: self.driver,
                        filter: VersionFilter::default(),
                    }))
                } else {
                    PageEvent::Navigate(NavAction::Pop)
                };
            }
            return PageEvent::Ignored;
        }

        match self.edit.handle_input(&input) {
            EditEvent::Changed => {
                self.error = None;
                PageEvent::Handled
            }
            EditEvent::Moved => PageEvent::Handled,
            EditEvent::Cancel => PageEvent::Navigate(NavAction::Pop),
            EditEvent::Submit => self.start_install(ctx),
            EditEvent::Unhandled => PageEvent::Ignored,
        }
    }

    fn render(&mut self, ctx: &Services, _route: &CatalogRoute, frame: &mut Frame, area: Rect) {
        self.header_hits.clear();
        let theme = ctx.ui().theme();
        let [header_area, body_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        let suffix = t!("catalog.instance_name_suffix");
        match &self.selection.loader {
            Some(loader) => {
                let loader_text = loader.to_string();
                super::render_flow_breadcrumb(
                    frame,
                    header_area,
                    &[
                        self.selection.game.as_ref(),
                        loader_text.as_str(),
                        suffix.as_ref(),
                    ],
                    theme,
                    &mut self.header_hits,
                );
            }
            None => {
                super::render_flow_breadcrumb(
                    frame,
                    header_area,
                    &[self.selection.game.as_ref(), suffix.as_ref()],
                    theme,
                    &mut self.header_hits,
                );
            }
        }
        let driver_name = ctx
            .catalog()
            .drivers()
            .get(self.driver)
            .copied()
            .map(driver_display::display_name)
            .unwrap_or_default();
        let summary = match &self.selection.loader {
            Some(loader) => format!("{driver_name} {} ({loader})", self.selection.game),
            None => format!("{driver_name} {}", self.selection.game),
        };
        let trimmed = self.edit.input().trim();
        let exists = self.instance_exists(ctx, trimmed);
        render_body(
            &self.edit,
            &summary,
            exists.then(|| t!("catalog.instance_exists_warning", instance = trimmed).into_owned()),
            self.error.as_deref(),
            frame,
            body_area,
            theme,
        );
    }

    fn keybindings(&self, _route: &CatalogRoute) -> Vec<KeyHint> {
        super::name_hints()
    }
}

fn render_body(
    edit: &TextEdit,
    summary: &str,
    warning: Option<String>,
    error: Option<&str>,
    frame: &mut Frame,
    area: Rect,
    theme: Theme,
) {
    let [
        _top_gap,
        summary_area,
        _mid_gap,
        input_area,
        _msg_gap,
        msg_area,
    ] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
    ])
    .areas(area);

    frame.render_widget(
        Paragraph::new(Line::styled(
            summary.to_owned(),
            Style::new().fg(theme.text_dim),
        )),
        summary_area,
    );

    let budget = usize::from(input_area.width).saturating_sub(2);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "› ",
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            ),
            Span::raw(edit.visible_display(budget)),
        ])),
        input_area,
    );

    if let Some(error) = error {
        frame.render_widget(
            Paragraph::new(Line::styled(
                error.to_owned(),
                Style::new().fg(theme.danger),
            ))
            .wrap(Wrap { trim: true }),
            msg_area,
        );
    } else if let Some(warning) = warning {
        frame.render_widget(
            Paragraph::new(Line::styled(warning, Style::new().fg(theme.warning)))
                .wrap(Wrap { trim: true }),
            msg_area,
        );
    }
}

fn default_instance_name(selection: &LoaderSelection) -> String {
    match &selection.loader {
        Some(loader) => format!("{}-{}", selection.game, loader),
        None => selection.game.to_string(),
    }
}
