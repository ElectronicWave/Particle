use crate::{
    app::shell::open_url,
    pages::route::{Route, ShellRoute},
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

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Section {
    Eula,
    ThirdParty,
}

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
enum Focus {
    #[default]
    Eula,
    ThirdParty,
    Start,
}

impl Focus {
    const fn row(section: Section) -> Self {
        match section {
            Section::Eula => Self::Eula,
            Section::ThirdParty => Self::ThirdParty,
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum DetailAction {
    Link(usize),
    Back,
    Decline,
    Agree,
}

const EULA_ACTIONS: [DetailAction; 4] = [
    DetailAction::Link(0),
    DetailAction::Back,
    DetailAction::Decline,
    DetailAction::Agree,
];
const THIRD_PARTY_ACTIONS: [DetailAction; 5] = [
    DetailAction::Link(0),
    DetailAction::Link(1),
    DetailAction::Back,
    DetailAction::Decline,
    DetailAction::Agree,
];

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Target {
    Row(Section),
    Start,
    Detail(DetailAction),
}

struct Component {
    name: &'static str,
    description: std::borrow::Cow<'static, str>,
    url: &'static str,
}

#[derive(Debug)]
pub struct ComplianceContent {
    selected: Focus,
    detail: Option<Section>,
    detail_focus: DetailAction,
    eula_checked: bool,
    third_party_checked: bool,
    hits: HitMap<Target>,
    error: Option<String>,
}

impl Default for ComplianceContent {
    fn default() -> Self {
        Self {
            selected: Focus::Eula,
            detail: None,
            detail_focus: DetailAction::Link(0),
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
    }

    fn on_input(&mut self, ctx: &Services, _route: &Route, input: InputEvent) -> PageEvent<Route> {
        if let InputEvent::Mouse(mouse) = input {
            if matches!(mouse.kind, MouseKind::ScrollUp | MouseKind::ScrollDown) {
                self.move_focus(mouse.kind == MouseKind::ScrollDown);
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

        if self.detail.is_some() {
            return match key.code {
                KeyCode::Up => {
                    self.move_focus(false);
                    PageEvent::Handled
                }
                KeyCode::Down => {
                    self.move_focus(true);
                    PageEvent::Handled
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    self.activate(ctx, Target::Detail(self.detail_focus))
                }
                KeyCode::Esc => {
                    self.close_detail();
                    PageEvent::Handled
                }
                _ => PageEvent::Ignored,
            };
        }

        match key.code {
            KeyCode::Up => {
                self.move_focus(false);
                PageEvent::Handled
            }
            KeyCode::Down => {
                self.move_focus(true);
                PageEvent::Handled
            }
            KeyCode::Enter | KeyCode::Char(' ') => match self.selected {
                Focus::Eula => {
                    self.open_detail(Section::Eula);
                    PageEvent::Handled
                }
                Focus::ThirdParty => {
                    self.open_detail(Section::ThirdParty);
                    PageEvent::Handled
                }
                Focus::Start => self.complete(ctx),
            },
            KeyCode::Esc | KeyCode::Char('q' | 'Q') => exit_launcher(),
            _ => PageEvent::Ignored,
        }
    }

    fn keybindings(&self, _route: &Route) -> Vec<KeyHint> {
        let mut hints = vec![KeyHint::label("↑/↓", t!("compliance.navigate"))];
        if self.detail.is_some() {
            let enter = match self.detail_focus {
                DetailAction::Link(_) => t!("common.open"),
                DetailAction::Back => t!("common.back"),
                DetailAction::Decline => t!("compliance.decline"),
                DetailAction::Agree => t!("compliance.agree"),
            };
            hints.push(KeyHint::new(KeyChord::plain(KeyCode::Enter), enter));
            hints.push(KeyHint::new(
                KeyChord::plain(KeyCode::Esc),
                t!("common.back"),
            ));
        } else {
            hints.push(KeyHint::new(
                KeyChord::plain(KeyCode::Enter),
                if self.selected == Focus::Start {
                    t!("compliance.finish_action")
                } else {
                    t!("compliance.review")
                },
            ));
            hints.push(KeyHint::new(
                KeyChord::plain(KeyCode::Esc),
                t!("compliance.exit"),
            ));
        }
        hints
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

        if let Some(section) = self.detail {
            self.render_detail(frame, content, section, theme);
        } else {
            self.render_overview(frame, content, theme);
        }
    }
}

impl ComplianceContent {
    fn render_overview(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        let [body_area, footer_area] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
        self.render_rows(frame, body_area, theme);
        self.render_overview_footer(frame, footer_area, theme);
    }

    fn render_rows(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        if area.is_empty() {
            return;
        }
        let row_width = 48.min(area.width);
        let row_x = area
            .x
            .saturating_add(area.width.saturating_sub(row_width) / 2);
        let rows_y = area.y.saturating_add(area.height.saturating_sub(3) / 2);
        self.render_row(
            frame,
            Rect::new(row_x, rows_y, row_width, 1),
            Section::Eula,
            theme,
        );
        if rows_y.saturating_add(2) < area.bottom() {
            self.render_row(
                frame,
                Rect::new(row_x, rows_y.saturating_add(2), row_width, 1),
                Section::ThirdParty,
                theme,
            );
        }
    }

    fn render_row(&mut self, frame: &mut Frame, area: Rect, section: Section, theme: Theme) {
        let selected = self.selected == Focus::row(section);
        let checked = self.section_checked(section);
        let label = match section {
            Section::Eula => t!("compliance.minecraft"),
            Section::ThirdParty => t!("compliance.third_party"),
        };
        let base_style = if selected {
            theme.selection_style()
        } else {
            Style::new().fg(theme.text)
        };
        let checkbox_style = if selected {
            theme.selection_style()
        } else if checked {
            Style::new().fg(theme.success)
        } else {
            Style::new().fg(theme.text_muted)
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(checkbox(checked), checkbox_style),
                Span::raw("  "),
                Span::styled(label, base_style),
            ]))
            .style(if selected {
                theme.selection_style()
            } else {
                Style::new()
            }),
            area,
        );
        self.hits.register(area, Target::Row(section));
    }

    fn render_overview_footer(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        if area.is_empty() {
            return;
        }
        let ready = self.ready();
        let button_text = format!("[ {} ]", t!("compliance.start"));
        let button_width = (UnicodeWidthStr::width(button_text.as_str()) as u16).min(area.width);
        let [status_area, button_area] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(button_width)]).areas(area);
        if let Some(error) = &self.error {
            frame.render_widget(
                Paragraph::new(Line::styled(error.clone(), Style::new().fg(theme.danger))),
                status_area,
            );
        }
        self.hits.register(button_area, Target::Start);
        let button_style = if self.selected == Focus::Start && ready {
            theme.selection_style()
        } else if ready {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(theme.text_dim)
        };
        frame.render_widget(
            Paragraph::new(Line::styled(button_text, button_style)).alignment(Alignment::Center),
            button_area,
        );
    }

    fn render_detail(&mut self, frame: &mut Frame, area: Rect, section: Section, theme: Theme) {
        let (title, description) = match section {
            Section::Eula => (
                t!("compliance.minecraft_title"),
                t!("compliance.minecraft_description"),
            ),
            Section::ThirdParty => (
                t!("compliance.third_party_title"),
                t!("compliance.third_party_description"),
            ),
        };
        let [
            title_area,
            _title_gap,
            description_area,
            _description_gap,
            body_area,
            footer_area,
        ] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(2),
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
            description_area,
        );

        match section {
            Section::Eula => self.render_eula_reference(frame, body_area, theme),
            Section::ThirdParty => self.render_third_party_references(frame, body_area, theme),
        }
        self.render_detail_footer(frame, footer_area, theme);
    }

    fn render_eula_reference(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        let [label_area, url_area, button_area, notice_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(area);
        frame.render_widget(
            Paragraph::new(Line::styled(
                t!("compliance.url_label"),
                Style::new().fg(theme.text_dim),
            )),
            label_area,
        );
        frame.render_widget(
            Paragraph::new(Line::styled(EULA_URL, Style::new().fg(theme.info))),
            url_area,
        );
        self.render_detail_button(
            frame,
            button_area,
            DetailAction::Link(0),
            &t!("compliance.open_eula"),
            theme,
        );
        frame.render_widget(
            Paragraph::new(Line::styled(
                t!("compliance.eula_notice"),
                Style::new().fg(theme.text_dim),
            ))
            .wrap(Wrap { trim: true }),
            notice_area,
        );
    }

    fn render_third_party_references(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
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
            let y = area.y.saturating_add((index as u16).saturating_mul(4));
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
        let [name_area, description_area, url_area, button_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        frame.render_widget(
            Paragraph::new(Line::styled(
                component.name.to_owned(),
                Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
            )),
            name_area,
        );
        frame.render_widget(
            Paragraph::new(Line::styled(
                component.description.into_owned(),
                Style::new().fg(theme.text_muted),
            )),
            description_area,
        );
        frame.render_widget(
            Paragraph::new(Line::styled(component.url, Style::new().fg(theme.info))),
            url_area,
        );
        self.render_detail_button(
            frame,
            button_area,
            DetailAction::Link(link_index),
            &t!("compliance.open_project"),
            theme,
        );
    }

    fn render_detail_button(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        action: DetailAction,
        label: &str,
        theme: Theme,
    ) {
        let text = format!("[ {label} ]");
        let width = (UnicodeWidthStr::width(text.as_str()) as u16).min(area.width);
        let button_area = Rect::new(area.x, area.y, width, 1);
        self.hits.register(button_area, Target::Detail(action));
        let style = if self.detail_focus == action {
            theme.selection_style()
        } else {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        };
        render_button(frame, button_area, text, style);
    }

    fn render_detail_footer(&mut self, frame: &mut Frame, area: Rect, theme: Theme) {
        if area.is_empty() {
            return;
        }
        let back_text = format!("[ {} ]", t!("common.back"));
        let decline_text = format!("[ {} ]", t!("compliance.decline"));
        let agree_text = format!("[ {} ]", t!("compliance.agree"));
        let back_width = (UnicodeWidthStr::width(back_text.as_str()) as u16).min(area.width);
        let decline_width = (UnicodeWidthStr::width(decline_text.as_str()) as u16).min(area.width);
        let agree_width = (UnicodeWidthStr::width(agree_text.as_str()) as u16).min(area.width);
        let [
            status_area,
            back_area,
            _back_gap,
            decline_area,
            _decline_gap,
            agree_area,
        ] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Length(back_width),
            Constraint::Length(1),
            Constraint::Length(decline_width),
            Constraint::Length(1),
            Constraint::Length(agree_width),
        ])
        .areas(area);

        if let Some(error) = &self.error {
            frame.render_widget(
                Paragraph::new(Line::styled(error.clone(), Style::new().fg(theme.danger))),
                status_area,
            );
        }
        self.hits
            .register(back_area, Target::Detail(DetailAction::Back));
        self.hits
            .register(decline_area, Target::Detail(DetailAction::Decline));
        self.hits
            .register(agree_area, Target::Detail(DetailAction::Agree));
        let back_style = if self.detail_focus == DetailAction::Back {
            theme.selection_style()
        } else {
            Style::new().fg(theme.text_muted)
        };
        let decline_style = if self.detail_focus == DetailAction::Decline {
            theme.selection_style()
        } else {
            Style::new().fg(theme.text_muted)
        };
        let agree_style = if self.detail_focus == DetailAction::Agree {
            theme.selection_style()
        } else {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        };
        render_button(frame, back_area, back_text, back_style);
        render_button(frame, decline_area, decline_text, decline_style);
        render_button(frame, agree_area, agree_text, agree_style);
    }

    fn activate(&mut self, ctx: &Services, target: Target) -> PageEvent<Route> {
        match target {
            Target::Row(section) => {
                self.open_detail(section);
                PageEvent::Handled
            }
            Target::Start if self.ready() => {
                self.selected = Focus::Start;
                self.complete(ctx)
            }
            Target::Start => PageEvent::Handled,
            Target::Detail(action) => {
                self.detail_focus = action;
                match action {
                    DetailAction::Link(index) => {
                        if let Some(url) =
                            self.detail.and_then(|section| detail_url(section, index))
                        {
                            match open_url(url) {
                                Ok(()) => self.error = None,
                                Err(error) => self.error = Some(error),
                            }
                        }
                    }
                    DetailAction::Back => self.close_detail(),
                    DetailAction::Decline => return exit_launcher(),
                    DetailAction::Agree => {
                        if let Some(section) = self.detail {
                            match section {
                                Section::Eula => self.eula_checked = true,
                                Section::ThirdParty => self.third_party_checked = true,
                            }
                        }
                        self.close_detail();
                    }
                }
                PageEvent::Handled
            }
        }
    }

    fn open_detail(&mut self, section: Section) {
        self.detail = Some(section);
        self.detail_focus = DetailAction::Link(0);
        self.selected = Focus::row(section);
        self.error = None;
    }

    fn close_detail(&mut self) {
        self.detail = None;
        self.detail_focus = DetailAction::Link(0);
        self.error = None;
    }

    fn move_focus(&mut self, forward: bool) {
        if let Some(section) = self.detail {
            let actions = detail_actions(section);
            let current = actions
                .iter()
                .position(|action| *action == self.detail_focus)
                .unwrap_or(0);
            let next = if forward {
                (current + 1).min(actions.len() - 1)
            } else {
                current.saturating_sub(1)
            };
            self.detail_focus = actions[next];
            self.error = None;
            return;
        }

        self.selected = match (self.selected, forward) {
            (Focus::Eula, false) => Focus::Eula,
            (Focus::Eula, true) => Focus::ThirdParty,
            (Focus::ThirdParty, false) => Focus::Eula,
            (Focus::ThirdParty, true) if self.ready() => Focus::Start,
            (Focus::ThirdParty, true) => Focus::ThirdParty,
            (Focus::Start, false) => Focus::ThirdParty,
            (Focus::Start, true) => Focus::Start,
        };
        self.error = None;
    }

    fn complete(&mut self, ctx: &Services) -> PageEvent<Route> {
        if !self.ready() {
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

fn detail_actions(section: Section) -> &'static [DetailAction] {
    match section {
        Section::Eula => &EULA_ACTIONS,
        Section::ThirdParty => &THIRD_PARTY_ACTIONS,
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

fn render_button(frame: &mut Frame, area: Rect, text: String, style: Style) {
    frame.render_widget(
        Paragraph::new(Line::styled(text, style)).alignment(Alignment::Center),
        area,
    );
}

fn checkbox(checked: bool) -> &'static str {
    if checked { "[✓]" } else { "[ ]" }
}

fn exit_launcher() -> PageEvent<Route> {
    PageEvent::Exit
}
