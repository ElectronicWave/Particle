use crate::{
    i18n,
    pages::route::{OnboardingRoute, Route},
    services::Services,
    t,
    widgets::list::{ClickActivation, ListAction, ListSelection},
};
use ratail::{
    Context as _, HitMap, InputEvent, KeyChord, KeyHint, MouseKind, NavAction, Page, PageEvent,
};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, BorderType, Borders, HighlightSpacing, List, ListItem, Paragraph},
};
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
enum Focus {
    #[default]
    List,
    Continue,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Target {
    Continue,
}

#[derive(Debug)]
pub struct LanguageContent {
    list: ListSelection,
    focus: Focus,
    hits: HitMap<Target>,
    error: Option<String>,
}

impl Default for LanguageContent {
    fn default() -> Self {
        Self {
            list: ListSelection::wrap(0).with_click_activation(ClickActivation::Single),
            focus: Focus::List,
            hits: HitMap::new(),
            error: None,
        }
    }
}

impl Page<Services> for LanguageContent {
    fn init(&mut self, _ctx: &Services, _route: &Route) {
        let locales = i18n::available_locales();
        self.list.set_len(locales.len());
        let current = i18n::current_locale();
        let selected = locales
            .iter()
            .position(|locale| locale.code == current)
            .unwrap_or(0);
        self.list.select(Some(selected));
        self.focus = Focus::List;
    }

    fn on_input(&mut self, ctx: &Services, _route: &Route, input: InputEvent) -> PageEvent<Route> {
        if let InputEvent::Mouse(mouse) = input {
            if let Some(target) = self.hits.hit_mouse_copied(mouse).map(|hit| hit.id)
                && target == Target::Continue
                && matches!(mouse.kind, MouseKind::Click | MouseKind::DoubleClick)
            {
                self.focus = Focus::Continue;
                return self.confirm(ctx);
            }
            return match self.list.handle_input(&input) {
                ListAction::Changed | ListAction::Activate(_) => {
                    self.focus = Focus::List;
                    self.apply_selection(ctx);
                    PageEvent::Handled
                }
                ListAction::Ignored => PageEvent::Ignored,
            };
        }

        let Some(key) = input.key() else {
            return PageEvent::Ignored;
        };
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return PageEvent::Ignored;
        }

        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                self.focus = match self.focus {
                    Focus::List => Focus::Continue,
                    Focus::Continue => Focus::List,
                };
                PageEvent::Handled
            }
            KeyCode::Up | KeyCode::Char('k') => {
                match self.focus {
                    Focus::List => {
                        self.list.previous();
                        self.apply_selection(ctx);
                    }
                    Focus::Continue => {
                        self.focus = Focus::List;
                    }
                }
                PageEvent::Handled
            }
            KeyCode::Down | KeyCode::Char('j') => {
                match self.focus {
                    Focus::List => {
                        self.list.next();
                        self.apply_selection(ctx);
                    }
                    Focus::Continue => {
                        self.focus = Focus::List;
                    }
                }
                PageEvent::Handled
            }
            KeyCode::Home | KeyCode::End | KeyCode::PageUp | KeyCode::PageDown => {
                self.focus = Focus::List;
                if self.list.handle_key(key.code) {
                    self.apply_selection(ctx);
                }
                PageEvent::Handled
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.confirm(ctx),
            KeyCode::Esc | KeyCode::Char('q' | 'Q') => exit_launcher(),
            _ => PageEvent::Ignored,
        }
    }

    fn keybindings(&self, _route: &Route) -> Vec<KeyHint> {
        vec![
            KeyHint::label("↑/↓", t!("compliance.navigate")),
            KeyHint::new(KeyChord::plain(KeyCode::Tab), t!("common.focus")),
            KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("compliance.next")),
            KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("compliance.exit")),
        ]
    }

    fn render(&mut self, ctx: &Services, _route: &Route, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        let theme = ctx.ui().theme();
        let block = Block::default()
            .title(format!(" {} ", t!("app.name")))
            .title_style(Style::new().fg(theme.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(theme.border_focused));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let content = Rect {
            x: inner.x.saturating_add(2),
            y: inner.y.saturating_add(1),
            width: inner.width.saturating_sub(4),
            height: inner.height.saturating_sub(2),
        };
        if content.is_empty() {
            return;
        }

        let locales = i18n::available_locales();
        let visible_locales = locales.len().clamp(1, 8) as u16;
        let panel_height = visible_locales.saturating_add(6).min(content.height);
        let panel_width = 56.min(content.width);
        let panel = Rect::new(
            content
                .x
                .saturating_add(content.width.saturating_sub(panel_width) / 2),
            content
                .y
                .saturating_add(content.height.saturating_sub(panel_height) / 2),
            panel_width,
            panel_height,
        );

        let [
            title_area,
            top_divider,
            _top_gap,
            list_area,
            _list_gap,
            divider_area,
            action_area,
        ] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(panel);

        frame.render_widget(
            Paragraph::new(Line::styled(
                t!("compliance.language_title"),
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            )),
            title_area,
        );
        frame.render_widget(
            Paragraph::new("─".repeat(top_divider.width as usize))
                .style(Style::new().fg(theme.divider)),
            top_divider,
        );

        let items = locales
            .iter()
            .map(|locale| ListItem::new(Line::raw(locale.name.clone())))
            .collect::<Vec<ListItem>>();
        self.list.set_area(list_area, items.len());
        let list_highlight = if self.focus == Focus::List {
            theme.selection_style()
        } else {
            Style::new().fg(theme.accent)
        };
        frame.render_stateful_widget(
            List::new(items)
                .style(Style::new().fg(theme.text))
                .highlight_style(list_highlight)
                .highlight_symbol("▸ ")
                .highlight_spacing(HighlightSpacing::Always),
            list_area,
            self.list.state_mut(),
        );

        frame.render_widget(
            Paragraph::new("─".repeat(divider_area.width as usize))
                .style(Style::new().fg(theme.divider)),
            divider_area,
        );

        let button_text = format!("[ {} ]", t!("compliance.next"));
        let button_width =
            (UnicodeWidthStr::width(button_text.as_str()) as u16).min(action_area.width);
        let [status_area, button_area] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(button_width)])
                .areas(action_area);
        if let Some(error) = &self.error {
            frame.render_widget(
                Paragraph::new(Line::styled(error.clone(), Style::new().fg(theme.danger))),
                status_area,
            );
        }
        self.hits.register(button_area, Target::Continue);
        let button_style = if self.focus == Focus::Continue {
            theme.selection_style()
        } else {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        };
        frame.render_widget(
            Paragraph::new(Line::styled(button_text, button_style)).alignment(Alignment::Center),
            button_area,
        );
    }
}

impl LanguageContent {
    fn apply_selection(&mut self, ctx: &Services) {
        match self.preview_selected_language() {
            Ok(()) => {
                self.error = None;
                ctx.redraw().trigger();
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn preview_selected_language(&self) -> Result<(), String> {
        let locales = i18n::available_locales();
        let Some(locale) = locales.get(self.list.index()) else {
            return Ok(());
        };
        if i18n::current_locale() != locale.code {
            i18n::set_locale(&locale.code).map_err(|error| format!("{error:#}"))?;
        }
        Ok(())
    }

    fn confirm(&mut self, ctx: &Services) -> PageEvent<Route> {
        match self.save_selected_language(ctx) {
            Ok(()) => PageEvent::Navigate(NavAction::Replace(Route::Onboarding(
                OnboardingRoute::Compliance,
            ))),
            Err(error) => {
                self.error = Some(error);
                PageEvent::Handled
            }
        }
    }

    fn save_selected_language(&self, ctx: &Services) -> Result<(), String> {
        let locales = i18n::available_locales();
        let Some(locale) = locales.get(self.list.index()) else {
            return Ok(());
        };
        let code = locale.code.clone();
        if i18n::current_locale() != code {
            i18n::set_locale(&code).map_err(|error| format!("{error:#}"))?;
        }

        let mut config = ctx.config().snapshot();
        if config.language.as_deref() == Some(code.as_str()) {
            return Ok(());
        }
        config.language = Some(code);
        ctx.update_config(config)
    }
}

fn exit_launcher() -> PageEvent<Route> {
    PageEvent::Exit
}
