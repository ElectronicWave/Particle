mod filter;
mod game_versions;
mod instance_name;
mod loader_versions;

use crate::t;
use elemental::{
    core::minecraft::MinecraftVersionId,
    driver::{driver::DriverDescriptor, loader_version::LoaderVersionId},
};
use ratail::{
    HitMap, InputEvent, KeyChord, KeyHint, Navigator, Page, PageEvent, PageOutcome, Router,
};
use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};

use self::filter::VersionFilter;
use self::game_versions::GameVersionsPage;
use self::instance_name::InstanceNamePage;
use self::loader_versions::LoaderVersionsPage;
use crate::drivers as driver_display;
use crate::pages::route::ShellRoute;
use crate::services::Services;
use crate::theme::Theme;
use crate::widgets::breadcrumb::Breadcrumb;
use crate::widgets::cycle::Cycle;
use crate::widgets::tabs::{TabBar, TabHit, cycle_index, tab_mouse_target, tab_step};
use crate::widgets::text_edit::TextEdit;
use ratail::MouseInput;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug, PartialEq, Eq)]
struct LoaderSelection {
    game: MinecraftVersionId,
    loader: Option<LoaderVersionId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CatalogRoute {
    GameVersions {
        driver: usize,
        filter: VersionFilter,
    },
    LoaderVersions {
        driver: usize,
        game: MinecraftVersionId,
        filter: VersionFilter,
    },
    /// The final installation step: name the instance and start the install.
    InstanceName {
        driver: usize,
        selection: LoaderSelection,
    },
}

struct CatalogRouter;

impl Router<Services, CatalogRoute> for CatalogRouter {
    fn create(
        &mut self,
        route: &CatalogRoute,
        _ctx: &Services,
    ) -> Box<dyn Page<Services, CatalogRoute>> {
        match route {
            CatalogRoute::GameVersions { .. } => Box::new(GameVersionsPage::default()),
            CatalogRoute::LoaderVersions { .. } => Box::new(LoaderVersionsPage::default()),
            CatalogRoute::InstanceName { driver, selection } => {
                Box::new(InstanceNamePage::new(*driver, selection.clone()))
            }
        }
    }
}

fn catalog_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::new(KeyChord::plain(KeyCode::Tab), t!("common.switch_tab")),
        KeyHint::label("←/→", t!("common.filter")),
        KeyHint::label("↑/↓", t!("common.scroll")),
        KeyHint::new(KeyChord::char('/'), t!("common.filter")),
        KeyHint::new(KeyChord::char('r'), t!("common.refresh")),
        KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.select")),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.return")),
    ]
}

fn loader_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::new(KeyChord::plain(KeyCode::Tab), t!("common.switch_tab")),
        KeyHint::label("↑/↓", t!("common.scroll")),
        KeyHint::new(KeyChord::char('/'), t!("common.filter")),
        KeyHint::new(KeyChord::char('r'), t!("common.refresh")),
        KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.select")),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.versions")),
    ]
}

fn filter_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::label("↑/↓", t!("common.scroll")),
        KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.select")),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.cancel")),
    ]
}

fn name_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.install")),
        KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.back")),
    ]
}

pub struct CatalogContent {
    nav: Navigator<Services, CatalogRoute, CatalogRouter>,
    driver_hits: HitMap<TabHit>,
}

impl CatalogContent {
    pub fn new(ctx: &Services) -> Self {
        Self {
            nav: Navigator::new(
                CatalogRouter,
                CatalogRoute::GameVersions {
                    driver: 0,
                    filter: VersionFilter::default(),
                },
                ctx,
            ),
            driver_hits: HitMap::new(),
        }
    }

    fn current_driver(&self) -> Option<usize> {
        match self.nav.current_route()? {
            CatalogRoute::GameVersions { driver, .. }
            | CatalogRoute::LoaderVersions { driver, .. }
            | CatalogRoute::InstanceName { driver, .. } => Some(*driver),
        }
    }

    fn cycle_filter(filter: VersionFilter, forward: bool) -> VersionFilter {
        Cycle::new(&VersionFilter::ORDER)
            .step(&filter, forward)
            .copied()
            .unwrap_or(filter)
    }

    fn handle_header_mouse(
        &mut self,
        ctx: &Services,
        mouse: MouseInput,
    ) -> Option<PageEvent<ShellRoute>> {
        let (driver, filter) = match self.nav.current_route()? {
            CatalogRoute::GameVersions { driver, filter } => (*driver, *filter),
            CatalogRoute::LoaderVersions { driver, filter, .. } => (*driver, *filter),
            CatalogRoute::InstanceName { .. } => return None,
        };
        let drivers_len = ctx.catalog().drivers().len();
        if let Some(target) = tab_mouse_target(&self.driver_hits, mouse, driver, drivers_len) {
            if target != driver {
                self.nav.reset(
                    CatalogRoute::GameVersions {
                        driver: target,
                        filter,
                    },
                    ctx,
                );
            }
            return Some(PageEvent::Handled);
        }
        None
    }

    fn handle_header_key(
        &mut self,
        ctx: &Services,
        key: KeyChord,
    ) -> Option<PageEvent<ShellRoute>> {
        let (driver, filter, game_versions) = match self.nav.current_route()? {
            CatalogRoute::GameVersions { driver, filter } => (*driver, *filter, true),
            CatalogRoute::LoaderVersions { driver, filter, .. } => (*driver, *filter, false),
            CatalogRoute::InstanceName { .. } => return None,
        };

        if let Some(step) = tab_step(key) {
            let next = cycle_index(ctx.catalog().drivers().len(), driver, step);
            if next == driver {
                return Some(PageEvent::Handled);
            }
            self.nav.reset(
                CatalogRoute::GameVersions {
                    driver: next,
                    filter,
                },
                ctx,
            );
            return Some(PageEvent::Handled);
        }

        if !game_versions {
            return None;
        }
        if !matches!(key.code, KeyCode::Left | KeyCode::Right) {
            return None;
        }
        let filter = Self::cycle_filter(filter, key.code == KeyCode::Right);
        self.nav
            .reset(CatalogRoute::GameVersions { driver, filter }, ctx);
        Some(PageEvent::Handled)
    }
}

impl Page<Services, ShellRoute> for CatalogContent {
    fn resume(&mut self, ctx: &Services, _route: &ShellRoute) {
        self.nav.resume_current(ctx);
    }

    fn pause(&mut self, ctx: &Services, _route: &ShellRoute) {
        self.nav.pause_current(ctx);
    }

    fn dispose(&mut self, ctx: &Services, _route: &ShellRoute) {
        self.nav.dispose_all(ctx);
    }

    fn render(&mut self, ctx: &Services, _route: &ShellRoute, frame: &mut Frame, area: Rect) {
        self.driver_hits.clear();
        let theme = ctx.ui().theme();
        let [driver_area, body_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        let driver = self.current_driver().unwrap_or_default();
        render_driver_tabs(
            frame,
            driver_area,
            ctx.catalog().drivers(),
            driver,
            theme,
            &mut self.driver_hits,
        );
        self.nav.render(ctx, frame, body_area);
    }

    fn on_input(
        &mut self,
        ctx: &Services,
        _route: &ShellRoute,
        input: InputEvent,
    ) -> PageEvent<ShellRoute> {
        if let InputEvent::Mouse(mouse) = input
            && let Some(event) = self.handle_header_mouse(ctx, mouse)
        {
            return event;
        }
        let key = input.key();
        match self.nav.handle_input(ctx, input) {
            PageOutcome::Ignored => {
                if let Some(key) = key
                    && let Some(event) = self.handle_header_key(ctx, key)
                {
                    return event;
                }
                PageEvent::Ignored
            }
            PageOutcome::Handled => PageEvent::Handled,
            PageOutcome::Exit => PageEvent::Exit,
        }
    }

    fn poll(&mut self, ctx: &Services, _route: &ShellRoute) -> PageEvent<ShellRoute> {
        match self.nav.poll_current(ctx) {
            PageOutcome::Ignored => PageEvent::Ignored,
            PageOutcome::Handled => PageEvent::Handled,
            PageOutcome::Exit => PageEvent::Exit,
        }
    }

    fn keybindings(&self, _route: &ShellRoute) -> Vec<KeyHint> {
        self.nav.keybindings()
    }
}

fn render_filter_bar(frame: &mut Frame, area: Rect, query: &TextEdit, theme: Theme) {
    let prefix = format!("{}: ", t!("common.filter"));
    let budget = usize::from(area.width).saturating_sub(UnicodeWidthStr::width(prefix.as_str()));
    let line = Line::from(vec![
        Span::styled(prefix, Style::new().fg(theme.accent)),
        Span::raw(query.visible_display(budget)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_flow_breadcrumb(
    frame: &mut Frame,
    area: Rect,
    segments: &[&str],
    theme: Theme,
    hits: &mut HitMap<usize>,
) {
    let breadcrumb = Breadcrumb::new(theme, segments);
    breadcrumb.register_hits(area, hits, |index| index);
    frame.render_widget(breadcrumb, area);
}

fn render_driver_tabs(
    frame: &mut Frame,
    area: Rect,
    drivers: &[DriverDescriptor],
    selected: usize,
    theme: Theme,
    hits: &mut HitMap<TabHit>,
) {
    let titles = drivers
        .iter()
        .map(|driver| driver_display::display_name(*driver))
        .collect::<Vec<_>>();
    let labels = titles.iter().map(AsRef::as_ref).collect::<Vec<&str>>();
    let tabs = TabBar::new(theme, &labels, selected);
    tabs.register_hits(area, hits);
    frame.render_widget(tabs, area);
}

fn render_filter_tabs(
    frame: &mut Frame,
    area: Rect,
    selected: VersionFilter,
    theme: Theme,
    hits: &mut HitMap<TabHit>,
) {
    let titles = VersionFilter::ORDER
        .iter()
        .map(|filter| filter.label().into_owned())
        .collect::<Vec<String>>();
    let labels = titles.iter().map(String::as_str).collect::<Vec<&str>>();
    let index = VersionFilter::ORDER
        .iter()
        .position(|filter| *filter == selected)
        .unwrap_or(0);
    let tabs = TabBar::new(theme, &labels, index).secondary();
    tabs.register_hits(area, hits);
    frame.render_widget(tabs, area);
}
