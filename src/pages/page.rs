use crate::t;
use ratail::{HitMap, InputEvent, KeyChord, KeyHint, MouseKind, NavAction, Page, PageEvent};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    widgets::{Block, Borders, Padding},
};
use unicode_width::UnicodeWidthStr;

use crate::pages::route::ShellRoute;
use crate::services::Services;
use crate::widgets::panel;
use crate::widgets::sidebar::Sidebar;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Focus {
    Sidebar,
    Content,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum ShellTarget {
    Sidebar,
    Route(ShellRoute),
    Content,
}

fn sidebar_hints() -> Vec<KeyHint> {
    vec![
        KeyHint::label("↑/↓", t!("common.browse")),
        KeyHint::label("1-6", t!("common.switch_tab")),
        KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.focus")),
    ]
}

/// Persistent shell layout that renders the sidebar alongside the active tab content.
pub struct ShellChrome {
    focus: Focus,
    hits: HitMap<ShellTarget>,
}

impl ShellChrome {
    pub fn new(focus: Focus) -> Self {
        Self {
            focus,
            hits: HitMap::new(),
        }
    }

    pub fn focus(&self) -> Focus {
        self.focus
    }

    pub fn set_focus(&mut self, focus: Focus) {
        self.focus = focus;
    }

    pub fn keybindings(
        &self,
        route: &ShellRoute,
        content: &dyn Page<Services, ShellRoute>,
    ) -> Vec<KeyHint> {
        match self.focus {
            Focus::Sidebar => sidebar_hints(),
            Focus::Content => content.keybindings(route),
        }
    }

    pub fn on_input(
        &mut self,
        ctx: &Services,
        route: &ShellRoute,
        content: &mut dyn Page<Services, ShellRoute>,
        input: InputEvent,
    ) -> PageEvent<ShellRoute> {
        if let InputEvent::Mouse(mouse) = input {
            let Some(hit) = self.hits.hit_mouse_copied(mouse) else {
                return PageEvent::Ignored;
            };
            return match hit.id {
                ShellTarget::Route(target) => match mouse.kind {
                    MouseKind::Click | MouseKind::DoubleClick => {
                        if target.index() == route.index() {
                            self.focus = Focus::Content;
                            PageEvent::Handled
                        } else {
                            self.focus = Focus::Sidebar;
                            PageEvent::Navigate(NavAction::Replace(target))
                        }
                    }
                    MouseKind::ScrollDown => self.navigate_to(route, route.next()),
                    MouseKind::ScrollUp => self.navigate_to(route, route.previous()),
                    _ => PageEvent::Ignored,
                },
                ShellTarget::Sidebar => match mouse.kind {
                    MouseKind::Click => {
                        self.focus = Focus::Sidebar;
                        PageEvent::Handled
                    }
                    MouseKind::ScrollDown => self.navigate_to(route, route.next()),
                    MouseKind::ScrollUp => self.navigate_to(route, route.previous()),
                    _ => PageEvent::Ignored,
                },
                ShellTarget::Content => {
                    let was_unfocused = self.focus != Focus::Content;
                    let is_focus_click = was_unfocused
                        && matches!(
                            mouse.kind,
                            MouseKind::Click | MouseKind::DoubleClick | MouseKind::RightClick
                        );
                    if was_unfocused
                        && matches!(
                            mouse.kind,
                            MouseKind::Click
                                | MouseKind::DoubleClick
                                | MouseKind::RightClick
                                | MouseKind::ScrollUp
                                | MouseKind::ScrollDown
                        )
                    {
                        self.focus = Focus::Content;
                    }
                    // Consume the focus-transferring click so unfocused SingleClick rows
                    // (e.g. Settings toggles) are not accidentally triggered on focus.
                    if is_focus_click && mouse.kind == MouseKind::Click {
                        return PageEvent::Handled;
                    }
                    match content.on_input(ctx, route, InputEvent::Mouse(mouse)) {
                        PageEvent::Ignored if was_unfocused => PageEvent::Handled,
                        event => event,
                    }
                }
            };
        }

        match self.focus {
            Focus::Sidebar => match input {
                InputEvent::Key(key) => self.on_sidebar_key(route, key),
                InputEvent::Paste(_) | InputEvent::Mouse(_) => PageEvent::Ignored,
            },
            Focus::Content => {
                let is_esc = input == InputEvent::Key(KeyChord::plain(KeyCode::Esc));
                match content.on_input(ctx, route, input) {
                    PageEvent::Ignored if is_esc => {
                        self.focus = Focus::Sidebar;
                        PageEvent::Handled
                    }
                    event => event,
                }
            }
        }
    }

    pub fn render(
        &mut self,
        ctx: &Services,
        route: &ShellRoute,
        content: &mut dyn Page<Services, ShellRoute>,
        frame: &mut Frame,
        area: Rect,
    ) {
        self.hits.clear();
        let theme = ctx.ui().theme();
        let [sidebar_area, _gutter, content_area] = Layout::horizontal([
            Constraint::Length(sidebar_width()),
            Constraint::Length(2),
            Constraint::Fill(1),
        ])
        .areas(area);

        let sidebar_items = ShellRoute::all()
            .iter()
            .map(|route| route.label().to_string())
            .collect::<Vec<String>>();

        frame.render_widget(
            Sidebar::new(
                sidebar_items,
                route.index(),
                self.focus == Focus::Sidebar,
                theme,
            ),
            sidebar_area,
        );
        self.hits.register(sidebar_area, ShellTarget::Sidebar);
        let sidebar_inner = Block::default()
            .borders(Borders::ALL)
            .padding(Padding::horizontal(1))
            .inner(sidebar_area);
        let scroll_offset = Sidebar::scroll_offset(route.index(), sidebar_inner.height);
        for (row_offset, item_route) in ShellRoute::all().iter().skip(scroll_offset).enumerate() {
            if (row_offset as u16) >= sidebar_inner.height {
                break;
            }
            let row = Rect::new(
                sidebar_inner.x,
                sidebar_inner.y + row_offset as u16,
                sidebar_inner.width,
                1,
            );
            self.hits.register(row, ShellTarget::Route(*item_route));
        }

        self.hits.register(content_area, ShellTarget::Content);
        let inner = panel::render(frame, content_area, theme, self.focus == Focus::Content);
        content.render(ctx, route, frame, inner);
    }

    fn on_sidebar_key(&mut self, route: &ShellRoute, key: KeyChord) -> PageEvent<ShellRoute> {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return PageEvent::Ignored;
        }
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.navigate_to(route, route.next()),
            KeyCode::Up | KeyCode::Char('k') => self.navigate_to(route, route.previous()),
            KeyCode::Enter | KeyCode::Right | KeyCode::Tab | KeyCode::Char('l') => {
                self.focus = Focus::Content;
                PageEvent::Handled
            }
            KeyCode::Char(digit @ '1'..='9') => {
                let index = (digit as usize) - ('1' as usize);
                if let Some(&target) = ShellRoute::all().get(index) {
                    self.navigate_to(route, target)
                } else {
                    PageEvent::Ignored
                }
            }
            _ => PageEvent::Ignored,
        }
    }

    fn navigate_to(&self, current: &ShellRoute, target: ShellRoute) -> PageEvent<ShellRoute> {
        if target.index() == current.index() {
            PageEvent::Handled
        } else {
            PageEvent::Navigate(NavAction::Replace(target))
        }
    }
}

fn sidebar_width() -> u16 {
    let longest = ShellRoute::all()
        .iter()
        .map(|route| UnicodeWidthStr::width(route.label().as_ref()))
        .max()
        .unwrap_or_default() as u16;

    (longest + 8).clamp(18, 26)
}
