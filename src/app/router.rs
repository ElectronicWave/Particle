use std::time::{Duration, Instant};

use ratail::{
    HitMap, InputEvent, KeyHint, ModalPage, MouseKind, NavAction, Page, PageEvent, Router, TabHost,
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::pages::contents::accounts::AccountsContent;
use crate::pages::contents::catalog::CatalogContent;
use crate::pages::contents::compliance::ComplianceContent;
use crate::pages::contents::downloads::DownloadsContent;
use crate::pages::contents::home::HomeContent;
use crate::pages::contents::instances::InstancesContent;
use crate::pages::contents::language::LanguageContent;
use crate::pages::contents::settings::SettingsContent;
use crate::pages::page::{Focus, ShellChrome};
use crate::pages::route::{OnboardingRoute, Route, ShellRoute};

use crate::services::{Services, Toast, ToastKind};
use crate::theme::Theme;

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

struct ShellTabRouter;

impl Router<Services, ShellRoute> for ShellTabRouter {
    fn create(
        &mut self,
        route: &ShellRoute,
        ctx: &Services,
    ) -> Box<dyn Page<Services, ShellRoute>> {
        match route {
            ShellRoute::Home => Box::new(HomeContent::default()),
            ShellRoute::Instances => Box::new(ModalPage::new(InstancesContent::default())),
            ShellRoute::Catalog => Box::new(CatalogContent::new(ctx)),
            ShellRoute::Downloads => Box::new(DownloadsContent::default()),
            ShellRoute::Accounts => Box::new(AccountsContent::new(ctx)),
            ShellRoute::Settings(_) => Box::new(SettingsContent::default()),
        }
    }
}

/// Keep-alive multi-workspace shell powered by [`ratail::TabHost`]: lazily initializes
/// each sidebar tab, preserves local page state across switches, negotiates safe exit
/// when background tasks or offline auth servers are active, drains shell navigation events,
/// and displays transient global toast notifications.
struct ShellFlow {
    tabs: TabHost<Services, ShellRoute, ShellTabRouter, usize>,
    chrome: ShellChrome,
    active_toast: Option<Toast>,
    toast_hits: HitMap<()>,
}

impl ShellFlow {
    fn new(route: ShellRoute, ctx: &Services) -> Self {
        Self {
            tabs: TabHost::new_keyed(ShellTabRouter, route.index(), route, ctx),
            chrome: ShellChrome::new(Focus::Content),
            active_toast: None,
            toast_hits: HitMap::new(),
        }
    }

    fn switch_to(&mut self, ctx: &Services, target: ShellRoute, focus_content: bool) {
        self.tabs.select(target.index(), target, ctx);
        if focus_content {
            self.chrome.set_focus(Focus::Content);
        }
    }

    fn sync_toasts(&mut self, ctx: &Services) -> bool {
        let mut changed = false;
        let now = Instant::now();
        for toast in ctx.ui().drain_toasts() {
            if toast.expires_at > now {
                self.active_toast = Some(toast);
                changed = true;
            }
        }
        if self
            .active_toast
            .as_ref()
            .is_some_and(|toast| now >= toast.expires_at)
        {
            self.active_toast = None;
            changed = true;
        }
        changed
    }

    fn handle_shell_event(
        &mut self,
        ctx: &Services,
        event: PageEvent<ShellRoute>,
        from_sidebar: bool,
    ) -> PageEvent<Route> {
        match event {
            PageEvent::Ignored => PageEvent::Ignored,
            PageEvent::Handled => PageEvent::Handled,
            PageEvent::Exit => PageEvent::Exit,
            PageEvent::Navigate(
                NavAction::Replace(target) | NavAction::Push(target) | NavAction::Reset(target),
            ) => {
                self.switch_to(ctx, target, !from_sidebar);
                PageEvent::Handled
            }
            PageEvent::Navigate(NavAction::Pop) => {
                self.chrome.set_focus(Focus::Sidebar);
                PageEvent::Handled
            }
        }
    }
}

impl Page<Services> for ShellFlow {
    fn resume(&mut self, ctx: &Services, _route: &Route) {
        self.tabs.resume_current(ctx);
    }

    fn pause(&mut self, ctx: &Services, _route: &Route) {
        self.tabs.pause_current(ctx);
    }

    fn dispose(&mut self, ctx: &Services, _route: &Route) {
        self.tabs.dispose_all(ctx);
    }

    fn on_exit(&mut self, ctx: &Services, _route: &Route) -> bool {
        if !self.tabs.request_exit(ctx) {
            return false;
        }
        let busy = ctx.install().has_running() || ctx.launch().has_offline_server_running();
        !busy || ctx.ui().arm_quit_warning(Duration::from_secs(4))
    }

    fn on_input(&mut self, ctx: &Services, _route: &Route, input: InputEvent) -> PageEvent<Route> {
        if let InputEvent::Mouse(mouse) = input
            && matches!(mouse.kind, MouseKind::Click | MouseKind::RightClick)
            && self.toast_hits.hit_mouse_copied(mouse).is_some()
        {
            self.active_toast = None;
            return PageEvent::Handled;
        }

        let was_sidebar = self.chrome.focus() == Focus::Sidebar;
        let Some((route, page)) = self.tabs.current_mut() else {
            return PageEvent::Ignored;
        };
        let route = *route;
        let event = self.chrome.on_input(ctx, &route, page, input);
        let stays_in_sidebar = was_sidebar && self.chrome.focus() == Focus::Sidebar;
        self.handle_shell_event(ctx, event, stays_in_sidebar)
    }

    fn poll(&mut self, ctx: &Services, _route: &Route) -> PageEvent<Route> {
        let mut handled = self.sync_toasts(ctx);
        for target in ctx.ui().drain_navigations() {
            self.switch_to(ctx, target, true);
            handled = true;
        }
        let event = self.tabs.poll_current(ctx);
        match self.handle_shell_event(ctx, event, false) {
            PageEvent::Ignored if handled => PageEvent::Handled,
            other => other,
        }
    }

    fn keybindings(&self, _route: &Route) -> Vec<KeyHint> {
        match self.tabs.current() {
            Some((route, page)) => self.chrome.keybindings(route, page),
            None => Vec::new(),
        }
    }

    fn render(&mut self, ctx: &Services, _route: &Route, frame: &mut Frame, area: Rect) {
        self.toast_hits.clear();
        self.sync_toasts(ctx);
        let theme = ctx.ui().theme();

        let (body_area, toast_area) = if self.active_toast.is_some() && area.height > 3 {
            let [body, toast] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
            (body, Some(toast))
        } else {
            (area, None)
        };

        if let Some((route, page)) = self.tabs.current_mut() {
            let route = *route;
            self.chrome.render(ctx, &route, page, frame, body_area);
        }

        if let (Some(toast), Some(toast_area)) = (&self.active_toast, toast_area) {
            self.toast_hits.register(toast_area, ());
            render_toast(toast, frame, toast_area, theme);
        }
    }
}

fn render_toast(toast: &Toast, frame: &mut Frame, area: Rect, theme: Theme) {
    let (prefix, color) = match toast.kind {
        ToastKind::Success => ("✓ ", theme.success),
        ToastKind::Error => ("✗ ", theme.danger),
    };
    let single_line = toast.message.lines().next().unwrap_or(&toast.message);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(prefix, Style::new().fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(single_line.to_owned(), Style::new().fg(color)),
        ])),
        area,
    );
}
