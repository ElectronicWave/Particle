use crate::{
    app::shell::open_url,
    pages::route::{OnboardingRoute, Route, ShellRoute},
    services::Services,
    t,
    theme::Theme,
};
use ratail::{HitMap, InputEvent, KeyChord, KeyHint, MouseKind, NavAction, Page, PageEvent};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

const EULA_URL: &str = "https://www.minecraft.net/en-us/eula";
const AUTHLIB_INJECTOR_URL: &str = "https://github.com/yushijinhun/authlib-injector";
const ELEMENTAL_URL: &str = "https://github.com/ElectronicWave/Elemental";

const SPLIT_MIN_WIDTH: u16 = 72;
const LEFT_COLUMN_WIDTH: u16 = 26;

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
enum Section {
    #[default]
    Eula,
    ThirdParty,
}

impl Section {
    const ALL: [Self; 2] = [Self::Eula, Self::ThirdParty];

    const fn other(self) -> Self {
        match self {
            Self::Eula => Self::ThirdParty,
            Self::ThirdParty => Self::Eula,
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum DetailItem {
    Link(usize),
    Agree,
    Decline,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum FooterAction {
    Back,
    Start,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Focus {
    List,
    Detail(DetailItem),
    Footer(FooterAction),
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Target {
    Section(Section),
    Detail(DetailItem),
    Footer(FooterAction),
}

struct Component {
    name: &'static str,
    description: std::borrow::Cow<'static, str>,
    url: &'static str,
}

#[derive(Debug)]
pub struct ComplianceContent {
    section: Section,
    focus: Focus,
    eula_checked: bool,
    third_party_checked: bool,
    hits: HitMap<Target>,
    error: Option<String>,
}

impl Default for ComplianceContent {
    fn default() -> Self {
        Self {
            section: Section::Eula,
            focus: Focus::List,
            eula_checked: false,
            third_party_checked: false,
            hits: HitMap::new(),
            error: None,
        }
    }
}

impl Page<Services> for ComplianceContent {
    fn init(&mut self, ctx: &Services, _route: &Route) {
        let config = ctx.config().snapshot();
        self.eula_checked = config.eula_accepted;
        self.third_party_checked = config.third_party_acknowledged;
        self.section = self.first_unchecked().unwrap_or(Section::Eula);
        self.focus = if self.ready() {
            Focus::Footer(FooterAction::Start)
        } else {
            Focus::List
        };
    }

    fn on_input(&mut self, ctx: &Services, _route: &Route, input: InputEvent) -> PageEvent<Route> {
        if let InputEvent::Mouse(mouse) = input {
            if matches!(mouse.kind, MouseKind::ScrollUp | MouseKind::ScrollDown) {
                self.section = self.section.other();
                self.focus = Focus::List;
                self.error = None;
                return PageEvent::Handled;
            }
            let Some(target) = self.hits.hit_mouse_copied(mouse).map(|hit| hit.id) else {
                return PageEvent::Ignored;
            };
            if !matches!(mouse.kind, MouseKind::Click | MouseKind::DoubleClick) {
                return PageEvent::Ignored;
            }
            return self.activate(ctx, target);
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

        match self.focus {
            Focus::List => self.on_list_key(key.code),
            Focus::Detail(item) => self.on_detail_key(ctx, item, key.code),
            Focus::Footer(action) => self.on_footer_key(ctx, action, key.code),
        }
    }

    fn keybindings(&self, _route: &Route) -> Vec<KeyHint> {
        match self.focus {
            Focus::List => vec![
                KeyHint::label("↑/↓", t!("compliance.navigate")),
                KeyHint::new(KeyChord::plain(KeyCode::Tab), t!("common.focus")),
                KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("compliance.review")),
                KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.back")),
                KeyHint::new(KeyChord::char('q'), t!("compliance.exit")),
            ],
            Focus::Detail(item) => {
                let enter = match item {
                    DetailItem::Link(_) => t!("common.open"),
                    DetailItem::Agree => t!("compliance.agree"),
                    DetailItem::Decline => t!("compliance.decline"),
                };
                let nav = if self.section_checked(self.section) {
                    "↑/↓"
                } else {
                    "↑/↓/←/→"
                };
                vec![
                    KeyHint::label(nav, t!("compliance.navigate")),
                    KeyHint::new(KeyChord::plain(KeyCode::Tab), t!("common.focus")),
                    KeyHint::new(KeyChord::plain(KeyCode::Enter), enter),
                    KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.return")),
                ]
            }
            Focus::Footer(action) => {
                let enter = match action {
                    FooterAction::Back => t!("common.back"),
                    FooterAction::Start => t!("compliance.finish_action"),
                };
                vec![
                    KeyHint::label("←/→", t!("compliance.navigate")),
                    KeyHint::new(KeyChord::plain(KeyCode::Tab), t!("common.focus")),
                    KeyHint::new(KeyChord::plain(KeyCode::Enter), enter),
                    KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.back")),
                ]
            }
        }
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

        let [body_area, footer_divider, footer_area] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(content);

        if body_area.width >= SPLIT_MIN_WIDTH {
            let [list_area, divider_area, detail_area] = Layout::horizontal([
                Constraint::Length(LEFT_COLUMN_WIDTH),
                Constraint::Length(3),
                Constraint::Fill(1),
            ])
            .areas(body_area);
            self.render_section_list(frame, list_area, theme);
            render_vertical_divider(frame, divider_area, theme);
            self.render_detail_pane(frame, detail_area, theme);
        } else {
            let [list_area, divider_area, _gap, detail_area] = Layout::vertical([
                Constraint::Length(Section::ALL.len() as u16),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .areas(body_area);
            self.render_section_list(frame, list_area, theme);
            render_horizontal_divider(frame, divider_area, theme);
            self.render_detail_pane(frame, detail_area, theme);
        }

        render_horizontal_divider(frame, footer_divider, theme);
        self.render_footer(frame, footer_area, theme);
    }
}

impl ComplianceContent {
    fn on_list_key(&mut self, code: KeyCode) -> PageEvent<Route> {
        match code {
            KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'k') => {
                self.section = self.section.other();
                self.error = None;
                PageEvent::Handled
            }
            KeyCode::Enter
            | KeyCode::Char(' ')
            | KeyCode::Right
            | KeyCode::Char('l')
            | KeyCode::Tab => {
                self.focus = Focus::Detail(self.default_detail_item());
                self.error = None;
                PageEvent::Handled
            }
            KeyCode::BackTab => {
                self.focus = Focus::Footer(self.default_footer_action());
                self.error = None;
                PageEvent::Handled
            }
            KeyCode::Esc => back_to_language(),
            KeyCode::Char('q' | 'Q') => exit_launcher(),
            _ => PageEvent::Ignored,
        }
    }

    fn on_detail_key(
        &mut self,
        ctx: &Services,
        current: DetailItem,
        code: KeyCode,
    ) -> PageEvent<Route> {
        match code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.step_detail(current, false);
                PageEvent::Handled
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.step_detail(current, true);
                PageEvent::Handled
            }
            KeyCode::Right | KeyCode::Char('l') if current == DetailItem::Agree => {
                self.focus = Focus::Detail(DetailItem::Decline);
                self.error = None;
                PageEvent::Handled
            }
            KeyCode::Left | KeyCode::Char('h') if current == DetailItem::Decline => {
                self.focus = Focus::Detail(DetailItem::Agree);
                self.error = None;
                PageEvent::Handled
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Esc | KeyCode::BackTab => {
                self.focus = Focus::List;
                self.error = None;
                PageEvent::Handled
            }
            KeyCode::Tab => {
                self.focus = Focus::Footer(self.default_footer_action());
                self.error = None;
                PageEvent::Handled
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.activate(ctx, Target::Detail(current)),
            KeyCode::Char('q' | 'Q') => exit_launcher(),
            _ => PageEvent::Ignored,
        }
    }

    fn on_footer_key(
        &mut self,
        ctx: &Services,
        current: FooterAction,
        code: KeyCode,
    ) -> PageEvent<Route> {
        match code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.step_footer(current, false);
                PageEvent::Handled
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.step_footer(current, true);
                PageEvent::Handled
            }
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                self.focus = Focus::Detail(self.default_detail_item());
                self.error = None;
                PageEvent::Handled
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.focus = Focus::List;
                self.error = None;
                PageEvent::Handled
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.activate(ctx, Target::Footer(current)),
            KeyCode::Esc => back_to_language(),
            KeyCode::Char('q' | 'Q') => exit_launcher(),
            _ => PageEvent::Ignored,
        }
    }

    fn render_section_list(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        let list_focused = self.focus == Focus::List;
        for (index, section) in Section::ALL.into_iter().enumerate() {
            let y = area.y.saturating_add(index as u16);
            if y >= area.bottom() {
                break;
            }
            let row = Rect::new(area.x, y, area.width, 1);
            let selected = self.section == section;
            let checked = self.section_checked(section);
            let label = match section {
                Section::Eula => t!("compliance.minecraft"),
                Section::ThirdParty => t!("compliance.third_party"),
            };

            let marker = if selected { "▌ " } else { "  " };
            let (row_style, marker_style, check_style, text_style) = if selected && list_focused {
                let s = theme.selection_style();
                (s, s, s, s)
            } else if selected {
                (
                    Style::new(),
                    Style::new().fg(theme.accent),
                    Style::new().fg(if checked { theme.success } else { theme.accent }),
                    Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
                )
            } else {
                (
                    Style::new(),
                    Style::new(),
                    Style::new().fg(if checked {
                        theme.success
                    } else {
                        theme.text_dim
                    }),
                    Style::new().fg(theme.text_muted),
                )
            };

            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(marker, marker_style),
                    Span::styled(checkbox(checked), check_style),
                    Span::styled(" ", row_style),
                    Span::styled(label, text_style),
                ]))
                .style(row_style),
                row,
            );
            self.hits.register(row, Target::Section(section));
        }
    }

    fn render_detail_pane(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        if area.is_empty() {
            return;
        }
        let (title, description) = match self.section {
            Section::Eula => (
                t!("compliance.minecraft_title"),
                t!("compliance.minecraft_description"),
            ),
            Section::ThirdParty => (
                t!("compliance.third_party_title"),
                t!("compliance.third_party_description"),
            ),
        };
        let desc_height = wrapped_line_count(&description, area.width).clamp(1, 3);
        let [
            title_area,
            _title_gap,
            desc_area,
            _desc_gap,
            body_area,
            action_area,
        ] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(desc_height),
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);

        frame.render_widget(
            Paragraph::new(Line::styled(
                title,
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
            )),
            title_area,
        );
        frame.render_widget(
            Paragraph::new(description)
                .style(Style::new().fg(theme.text_muted))
                .wrap(Wrap { trim: true }),
            desc_area,
        );

        match self.section {
            Section::Eula => self.render_eula_body(frame, body_area, theme),
            Section::ThirdParty => self.render_third_party_body(frame, body_area, theme),
        }

        self.render_agree_action(frame, action_area, theme);
    }

    fn render_eula_body(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        let [url_area, button_area, _rest] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(area);
        let focused = self.focus == Focus::Detail(DetailItem::Link(0));
        let bar = Span::styled(
            "│ ",
            Style::new().fg(if focused { theme.accent } else { theme.divider }),
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                bar.clone(),
                Span::styled(EULA_URL, Style::new().fg(theme.info)),
            ])),
            url_area,
        );
        frame.render_widget(Paragraph::new(Line::from(vec![bar])), button_area);
        self.render_detail_button(
            frame,
            Rect {
                x: button_area.x.saturating_add(2),
                width: button_area.width.saturating_sub(2),
                ..button_area
            },
            DetailItem::Link(0),
            &t!("compliance.open_eula"),
            theme,
        );
    }

    fn render_third_party_body(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        let components = [
            Component {
                name: "authlib-injector",
                description: t!("compliance.authlib_description"),
                url: AUTHLIB_INJECTOR_URL,
            },
            Component {
                name: "Elemental",
                description: t!("compliance.elemental_description"),
                url: ELEMENTAL_URL,
            },
        ];
        for (index, component) in components.into_iter().enumerate() {
            let y = area.y.saturating_add((index as u16).saturating_mul(5));
            if y >= area.bottom() {
                break;
            }
            self.render_component(
                frame,
                Rect {
                    y,
                    height: area.bottom().saturating_sub(y).min(4),
                    ..area
                },
                index,
                component,
                theme,
            );
        }
    }

    fn render_component(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        link_index: usize,
        component: Component,
        theme: Theme,
    ) {
        let [name_area, desc_area, url_area, button_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let focused = self.focus == Focus::Detail(DetailItem::Link(link_index));
        let bar = Span::styled(
            "│ ",
            Style::new().fg(if focused { theme.accent } else { theme.divider }),
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                bar.clone(),
                Span::styled(
                    component.name.to_owned(),
                    Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
                ),
            ])),
            name_area,
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                bar.clone(),
                Span::styled(
                    component.description.into_owned(),
                    Style::new().fg(theme.text_muted),
                ),
            ]))
            .wrap(Wrap { trim: true }),
            desc_area,
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                bar.clone(),
                Span::styled(component.url, Style::new().fg(theme.info)),
            ])),
            url_area,
        );
        frame.render_widget(Paragraph::new(Line::from(vec![bar])), button_area);
        self.render_detail_button(
            frame,
            Rect {
                x: button_area.x.saturating_add(2),
                width: button_area.width.saturating_sub(2),
                ..button_area
            },
            DetailItem::Link(link_index),
            &t!("compliance.open_project"),
            theme,
        );
    }

    fn render_detail_button(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        item: DetailItem,
        label: &str,
        theme: Theme,
    ) {
        if area.is_empty() {
            return;
        }
        let text = format!("[ {label} ]");
        let width = (UnicodeWidthStr::width(text.as_str()) as u16).min(area.width);
        let button_area = Rect::new(area.x, area.y, width, 1);
        self.hits.register(button_area, Target::Detail(item));
        let style = if self.focus == Focus::Detail(item) {
            theme.selection_style()
        } else {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        };
        render_button(frame, button_area, text, style);
    }

    fn render_agree_action(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        if area.is_empty() {
            return;
        }
        if self.section_checked(self.section) {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    format!("✓ {}", t!("compliance.status_agreed")),
                    Style::new().fg(theme.success).add_modifier(Modifier::BOLD),
                )),
                area,
            );
            return;
        }

        let agree_text = format!("[ {} ]", t!("compliance.agree"));
        let decline_text = format!("[ {} ]", t!("compliance.decline"));
        let agree_w = (UnicodeWidthStr::width(agree_text.as_str()) as u16).min(area.width);
        let decline_w = (UnicodeWidthStr::width(decline_text.as_str()) as u16).min(area.width);
        let [agree_area, _gap, decline_area, _rest] = Layout::horizontal([
            Constraint::Length(agree_w),
            Constraint::Length(1),
            Constraint::Length(decline_w),
            Constraint::Fill(1),
        ])
        .areas(area);

        self.hits
            .register(agree_area, Target::Detail(DetailItem::Agree));
        self.hits
            .register(decline_area, Target::Detail(DetailItem::Decline));

        let agree_style = if self.focus == Focus::Detail(DetailItem::Agree) {
            theme.selection_style()
        } else {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        };
        let decline_style = if self.focus == Focus::Detail(DetailItem::Decline) {
            Style::new()
                .fg(theme.accent_fg)
                .bg(theme.danger)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(theme.danger)
        };

        render_button(frame, agree_area, agree_text, agree_style);
        render_button(frame, decline_area, decline_text, decline_style);
    }

    fn render_footer(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        if area.is_empty() {
            return;
        }
        let ready = self.ready();
        let back_text = format!("[ {} ]", t!("common.back"));
        let start_text = format!("[ {} ]", t!("compliance.start"));
        let back_w = (UnicodeWidthStr::width(back_text.as_str()) as u16).min(area.width);
        let start_w = (UnicodeWidthStr::width(start_text.as_str()) as u16).min(area.width);

        let [status_area, back_area, _gap, start_area] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Length(back_w),
            Constraint::Length(1),
            Constraint::Length(start_w),
        ])
        .areas(area);

        if let Some(error) = &self.error {
            frame.render_widget(
                Paragraph::new(Line::styled(error.clone(), Style::new().fg(theme.danger))),
                status_area,
            );
        }

        self.hits
            .register(back_area, Target::Footer(FooterAction::Back));
        self.hits
            .register(start_area, Target::Footer(FooterAction::Start));

        let back_style = if self.focus == Focus::Footer(FooterAction::Back) {
            theme.selection_style()
        } else {
            Style::new().fg(theme.text_muted)
        };
        let start_style = if self.focus == Focus::Footer(FooterAction::Start) && ready {
            theme.selection_style()
        } else if ready {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(theme.text_dim)
        };

        render_button(frame, back_area, back_text, back_style);
        render_button(frame, start_area, start_text, start_style);
    }

    fn activate(&mut self, ctx: &Services, target: Target) -> PageEvent<Route> {
        match target {
            Target::Section(section) => {
                self.section = section;
                self.focus = Focus::List;
                self.error = None;
                PageEvent::Handled
            }
            Target::Detail(item) => {
                self.focus = Focus::Detail(item);
                match item {
                    DetailItem::Link(index) => {
                        if let Some(url) = detail_url(self.section, index) {
                            match open_url(url) {
                                Ok(()) => self.error = None,
                                Err(error) => self.error = Some(error),
                            }
                        }
                    }
                    DetailItem::Agree => {
                        match self.section {
                            Section::Eula => self.eula_checked = true,
                            Section::ThirdParty => self.third_party_checked = true,
                        }
                        self.error = None;
                        if let Some(next) = self.first_unchecked() {
                            self.section = next;
                            self.focus = Focus::Detail(DetailItem::Agree);
                        } else {
                            self.focus = Focus::Footer(FooterAction::Start);
                        }
                    }
                    DetailItem::Decline => return exit_launcher(),
                }
                PageEvent::Handled
            }
            Target::Footer(action) => match action {
                FooterAction::Back => back_to_language(),
                FooterAction::Start => self.complete(ctx),
            },
        }
    }

    fn detail_items(&self) -> Vec<DetailItem> {
        let mut items = match self.section {
            Section::Eula => vec![DetailItem::Link(0)],
            Section::ThirdParty => vec![DetailItem::Link(0), DetailItem::Link(1)],
        };
        if !self.section_checked(self.section) {
            items.push(DetailItem::Agree);
            items.push(DetailItem::Decline);
        }
        items
    }

    fn default_detail_item(&self) -> DetailItem {
        if self.section_checked(self.section) {
            DetailItem::Link(0)
        } else {
            DetailItem::Agree
        }
    }

    fn step_detail(&mut self, current: DetailItem, forward: bool) {
        let items = self.detail_items();
        let pos = items.iter().position(|item| *item == current).unwrap_or(0);
        let next = if forward {
            (pos + 1) % items.len()
        } else {
            (pos + items.len() - 1) % items.len()
        };
        self.focus = Focus::Detail(items[next]);
        self.error = None;
    }

    fn footer_actions(&self) -> Vec<FooterAction> {
        if self.ready() {
            vec![FooterAction::Back, FooterAction::Start]
        } else {
            vec![FooterAction::Back]
        }
    }

    fn default_footer_action(&self) -> FooterAction {
        if self.ready() {
            FooterAction::Start
        } else {
            FooterAction::Back
        }
    }

    fn step_footer(&mut self, current: FooterAction, forward: bool) {
        let actions = self.footer_actions();
        let pos = actions
            .iter()
            .position(|action| *action == current)
            .unwrap_or(0);
        let next = if forward {
            (pos + 1) % actions.len()
        } else {
            (pos + actions.len() - 1) % actions.len()
        };
        self.focus = Focus::Footer(actions[next]);
        self.error = None;
    }

    fn first_unchecked(&self) -> Option<Section> {
        if !self.eula_checked {
            Some(Section::Eula)
        } else if !self.third_party_checked {
            Some(Section::ThirdParty)
        } else {
            None
        }
    }

    fn complete(&mut self, ctx: &Services) -> PageEvent<Route> {
        if !self.ready() {
            self.error = Some(t!("compliance.incomplete_warning").into_owned());
            return PageEvent::Handled;
        }
        let mut config = ctx.config().snapshot();
        config.eula_accepted = true;
        config.third_party_acknowledged = true;
        match ctx.update_config(config) {
            Ok(()) => PageEvent::Navigate(NavAction::Reset(Route::Shell(ShellRoute::Home))),
            Err(error) => {
                self.error = Some(error);
                PageEvent::Handled
            }
        }
    }

    fn ready(&self) -> bool {
        self.eula_checked && self.third_party_checked
    }

    fn section_checked(&self, section: Section) -> bool {
        match section {
            Section::Eula => self.eula_checked,
            Section::ThirdParty => self.third_party_checked,
        }
    }
}

fn detail_url(section: Section, index: usize) -> Option<&'static str> {
    match (section, index) {
        (Section::Eula, 0) => Some(EULA_URL),
        (Section::ThirdParty, 0) => Some(AUTHLIB_INJECTOR_URL),
        (Section::ThirdParty, 1) => Some(ELEMENTAL_URL),
        _ => None,
    }
}

fn render_horizontal_divider(frame: &mut Frame, area: Rect, theme: Theme) {
    if area.is_empty() {
        return;
    }
    frame.render_widget(
        Paragraph::new("─".repeat(area.width as usize)).style(Style::new().fg(theme.divider)),
        area,
    );
}

fn render_vertical_divider(frame: &mut Frame, area: Rect, theme: Theme) {
    if area.is_empty() {
        return;
    }
    let lines = (0..area.height)
        .map(|_| Line::styled(" │ ", Style::new().fg(theme.divider)))
        .collect::<Vec<Line>>();
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_button(frame: &mut Frame, area: Rect, text: String, style: Style) {
    frame.render_widget(
        Paragraph::new(Line::styled(text, style)).alignment(Alignment::Center),
        area,
    );
}

fn wrapped_line_count(text: &str, width: u16) -> u16 {
    let max_width = (width as usize).max(1);
    let total = UnicodeWidthStr::width(text);
    total.div_ceil(max_width).max(1) as u16
}

fn checkbox(checked: bool) -> &'static str {
    if checked { "[✓]" } else { "[ ]" }
}

fn back_to_language() -> PageEvent<Route> {
    PageEvent::Navigate(NavAction::Replace(Route::Onboarding(
        OnboardingRoute::Language,
    )))
}

fn exit_launcher() -> PageEvent<Route> {
    PageEvent::Exit
}
