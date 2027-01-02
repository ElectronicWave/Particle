use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use ratail::{EventQueue, Redraw};

use crate::{app::lock_mutex, pages::route::ShellRoute, theme::Theme, widgets::spinner};

const TOAST_SUCCESS_TTL: Duration = Duration::from_secs(4);
const TOAST_ERROR_TTL: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub kind: ToastKind,
    pub message: String,
    pub expires_at: Instant,
}

/// Cloneable notification handle shared with background services to push
/// transient global toasts without touching page snapshots.
#[derive(Clone)]
pub(crate) struct Notifier {
    toasts: EventQueue<Toast>,
    redraw: Redraw,
}

impl Notifier {
    fn new(redraw: &Redraw) -> Self {
        Self {
            toasts: EventQueue::new(redraw),
            redraw: redraw.clone(),
        }
    }

    pub(crate) fn notify(&self, kind: ToastKind, message: impl Into<String>) {
        let message = message.into();
        if message.trim().is_empty() {
            return;
        }
        let ttl = match kind {
            ToastKind::Success => TOAST_SUCCESS_TTL,
            ToastKind::Error => TOAST_ERROR_TTL,
        };
        self.toasts.push(Toast {
            kind,
            message,
            expires_at: Instant::now() + ttl,
        });
        self.redraw.trigger_after(ttl);
    }

    pub(crate) fn success(&self, message: impl Into<String>) {
        self.notify(ToastKind::Success, message);
    }

    pub(crate) fn error(&self, message: impl Into<String>) {
        self.notify(ToastKind::Error, message);
    }

    fn drain(&self) -> Vec<Toast> {
        self.toasts.drain()
    }
}

pub struct UiService {
    redraw: Redraw,
    theme: Theme,
    nav_events: EventQueue<ShellRoute>,
    notifier: Notifier,
    quit_warning_until: Arc<Mutex<Option<Instant>>>,
}

impl UiService {
    pub(super) fn new() -> Self {
        let redraw = Redraw::new();
        let nav_events = EventQueue::new(&redraw);
        let notifier = Notifier::new(&redraw);
        Self {
            redraw,
            theme: Theme::dark(),
            nav_events,
            notifier,
            quit_warning_until: Arc::new(Mutex::new(None)),
        }
    }

    pub fn redraw(&self) -> &Redraw {
        &self.redraw
    }

    pub fn theme(&self) -> Theme {
        self.theme
    }

    pub(crate) fn notifier(&self) -> Notifier {
        self.notifier.clone()
    }

    /// Requests a top-level shell tab navigation (for example after starting a download).
    pub fn navigate(&self, route: ShellRoute) {
        self.nav_events.push(route);
    }

    /// Drains any queued top-level shell navigation requests.
    pub fn drain_navigations(&self) -> Vec<ShellRoute> {
        self.nav_events.drain()
    }

    /// Drains any queued toast notifications.
    pub fn drain_toasts(&self) -> Vec<Toast> {
        self.notifier.drain()
    }

    /// Returns the current spinner glyph and schedules the next animation frame.
    pub fn spinner_frame(&self) -> &'static str {
        self.request_frame(spinner::INTERVAL);
        spinner::frame()
    }

    /// Arms a quit confirmation warning. Returns `true` if a warning was already active
    /// (meaning the user confirmed quitting by pressing Ctrl+Q a second time).
    pub fn arm_quit_warning(&self, duration: Duration) -> bool {
        let now = Instant::now();
        let mut guard = lock_mutex(&self.quit_warning_until);
        if guard.is_some_and(|until| until > now) {
            *guard = None;
            return true;
        }
        *guard = Some(now + duration);
        drop(guard);
        self.request_frame(duration);
        self.redraw.trigger();
        false
    }

    pub fn is_quit_warning_active(&self) -> bool {
        let now = Instant::now();
        let mut guard = lock_mutex(&self.quit_warning_until);
        if guard.is_some_and(|until| until > now) {
            true
        } else {
            *guard = None;
            false
        }
    }

    /// Requests one repaint after `delay`, delegating deadline coalescing to [`Redraw`].
    pub fn request_frame(&self, delay: Duration) {
        self.redraw.trigger_after(delay);
    }
}
