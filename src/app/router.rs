use ratail::{InputEvent, KeyHint, ModalPage, Navigator, Page, PageEvent, PageOutcome, Router};
use ratatui::{Frame, layout::Rect};

use crate::pages::contents::accounts::AccountsContent;
use crate::pages::contents::catalog::CatalogContent;
use crate::pages::contents::compliance::ComplianceContent;
use crate::pages::contents::downloads::DownloadsContent;
use crate::pages::contents::home::HomeContent;
use crate::pages::contents::instances::InstancesContent;
use crate::pages::contents::language::LanguageContent;
use crate::pages::contents::settings::SettingsContent;
use crate::pages::page::ShellPage;
use crate::pages::route::{OnboardingRoute, Route, ShellRoute};

use crate::services::Services;

pub struct AppRouter;

impl Router<Services> for AppRouter {
    fn create(&mut self, route: &Route, ctx: &Services) -> Box<dyn Page<Services>> {
        match route {
            Route::Onboarding(OnboardingRoute::Language) => Box::new(LanguageContent::default()),
            Route::Onboarding(OnboardingRoute::Compliance) => {
                Box::new(ComplianceContent::default())
            }
            Route::Shell(route) => Box::new(ShellFlow::new(*route, ctx)),
        }
    }
}

struct ShellRouter;

impl Router<Services, ShellRoute> for ShellRouter {
    fn create(
        &mut self,
        route: &ShellRoute,
        ctx: &Services,
    ) -> Box<dyn Page<Services, ShellRoute>> {
        match route {
            ShellRoute::Home => shell(HomeContent::default()),
            ShellRoute::Instances => shell(ModalPage::new(InstancesContent::default())),
            ShellRoute::Catalog => shell(CatalogContent::new(ctx)),
            ShellRoute::Downloads => shell(DownloadsContent::default()),
            ShellRoute::Accounts => shell(AccountsContent::new(ctx)),
            ShellRoute::Settings => shell(SettingsContent::default()),
        }
    }
}

struct ShellFlow {
    nav: Navigator<Services, ShellRoute, ShellRouter>,
}

impl ShellFlow {
    fn new(route: ShellRoute, ctx: &Services) -> Self {
        Self {
            nav: Navigator::new(ShellRouter, route, ctx),
        }
    }
}

impl Page<Services> for ShellFlow {
    fn resume(&mut self, ctx: &Services, _route: &Route) {
        self.nav.resume_current(ctx);
    }

    fn pause(&mut self, ctx: &Services, _route: &Route) {
        self.nav.pause_current(ctx);
    }

    fn dispose(&mut self, ctx: &Services, _route: &Route) {
        self.nav.dispose_all(ctx);
    }

    fn on_input(&mut self, ctx: &Services, _route: &Route, input: InputEvent) -> PageEvent<Route> {
        match self.nav.handle_input(ctx, input) {
            PageOutcome::Ignored => PageEvent::Ignored,
            PageOutcome::Handled => PageEvent::Handled,
            PageOutcome::Exit => PageEvent::Exit,
        }
    }

    fn poll(&mut self, ctx: &Services, _route: &Route) -> PageEvent<Route> {
        match self.nav.poll_current(ctx) {
            PageOutcome::Ignored => PageEvent::Ignored,
            PageOutcome::Handled => PageEvent::Handled,
            PageOutcome::Exit => PageEvent::Exit,
        }
    }

    fn keybindings(&self, _route: &Route) -> Vec<KeyHint> {
        self.nav.keybindings()
    }

    fn render(&mut self, ctx: &Services, _route: &Route, frame: &mut Frame, area: Rect) {
        self.nav.render(ctx, frame, area);
    }
}

fn shell<C>(content: C) -> Box<dyn Page<Services, ShellRoute>>
where
    C: Page<Services, ShellRoute> + 'static,
{
    Box::new(ShellPage::new(content))
}
