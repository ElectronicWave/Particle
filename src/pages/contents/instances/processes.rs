use std::{
    path::PathBuf,
    time::{Duration, SystemTime},
};

use ratail::{HitMap, InputEvent, KeyChord, KeyHint, Modal, ModalOutcome, MouseKind};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, Padding, Paragraph, Wrap},
};

use crate::{
    services::{LaunchPhase, LaunchSessionInfo, Services},
    t,
    theme::Theme,
    widgets::list::{ListAction, ListSelection},
};

use super::{details::centered_popup, format_duration};

pub(super) enum ProcessModalOutcome {
    Closed,
    OpenLog {
        instance_name: String,
        log_path: PathBuf,
    },
}

pub(super) struct RunningProcessesModal {
    instance_name: String,
    list: ListSelection,
    hits: HitMap<()>,
}

impl RunningProcessesModal {
    pub(super) fn open(instance_name: String) -> Self {
        Self {
            instance_name,
            list: ListSelection::clamp(),
            hits: HitMap::new(),
        }
    }

    fn sessions(&self, ctx: &Services) -> Vec<LaunchSessionInfo> {
        let scoped = ctx.launch().sessions_for(&self.instance_name);
        if !scoped.is_empty() {
            scoped
        } else {
            ctx.launch().sessions()
        }
    }

    fn selected_session(&self, ctx: &Services) -> Option<LaunchSessionInfo> {
        let sessions = self.sessions(ctx);
        if sessions.is_empty() {
            return None;
        }
        let index = self.list.index().min(sessions.len() - 1);
        sessions.into_iter().nth(index)
    }
}

impl Modal<Services> for RunningProcessesModal {
    type Value = ProcessModalOutcome;

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> ModalOutcome<Self::Value> {
        if let InputEvent::Mouse(mouse) = input
            && matches!(mouse.kind, MouseKind::Click | MouseKind::RightClick)
            && self.hits.hit_mouse_copied(mouse).is_none()
        {
            return ModalOutcome::Completed(ProcessModalOutcome::Closed);
        }

        match self.list.handle_input(&input) {
            ListAction::Changed => return ModalOutcome::Handled,
            ListAction::Activate(_) => {
                if let Some(session) = self.selected_session(ctx)
                    && let Some(log_path) = session.phase.log_path()
                {
                    return ModalOutcome::Completed(ProcessModalOutcome::OpenLog {
                        instance_name: session.instance_name,
                        log_path: log_path.to_path_buf(),
                    });
                }
                return ModalOutcome::Handled;
            }
            ListAction::Ignored => {}
        }

        let Some(key) = input.key() else {
            return ModalOutcome::Ignored;
        };
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return ModalOutcome::Ignored;
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'Q') => {
                ModalOutcome::Completed(ProcessModalOutcome::Closed)
            }
            KeyCode::Char('l' | 'L') => {
                if let Some(session) = self.selected_session(ctx)
                    && let Some(log_path) = session.phase.log_path()
                {
                    return ModalOutcome::Completed(ProcessModalOutcome::OpenLog {
                        instance_name: session.instance_name,
                        log_path: log_path.to_path_buf(),
                    });
                }
                ModalOutcome::Handled
            }
            KeyCode::Char('x' | 'X') => {
                if let Some(session) = self.selected_session(ctx)
                    && session.phase.is_running()
                {
                    ctx.launch().stop_session(session.id);
                }
                ModalOutcome::Handled
            }
            KeyCode::Char('d' | 'D') | KeyCode::Delete => {
                if let Some(session) = self.selected_session(ctx)
                    && !session.phase.is_active()
                {
                    ctx.launch().dismiss_session(session.id);
                }
                ModalOutcome::Handled
            }
            KeyCode::Char('n' | 'N') => {
                ctx.launch().launch_instance(self.instance_name.clone());
                ModalOutcome::Handled
            }
            _ => ModalOutcome::Ignored,
        }
    }

    fn poll(&mut self, ctx: &Services) -> ModalOutcome<Self::Value> {
        let sessions = self.sessions(ctx);
        if sessions.iter().any(|s| s.phase.is_running()) {
            ctx.ui().request_frame(Duration::from_secs(1));
        }
        ModalOutcome::Ignored
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        let theme = ctx.ui().theme();
        let popup = centered_popup(area, 82, 18);
        frame.render_widget(Clear, popup);

        let sessions = self.sessions(ctx);
        let running = sessions.iter().filter(|s| s.phase.is_running()).count();
        let title = format!(
            " {} — {} ({}) ",
            t!("instances.processes_title"),
            self.instance_name,
            t!("home.running", count = running)
        );
        let block = Block::default()
            .title(title)
            .title_style(Style::new().fg(theme.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(theme.border_focused))
            .padding(Padding::new(1, 1, 1, 0));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        self.hits.register(popup, ());

        if sessions.is_empty() {
            self.list.clear_area();
            frame.render_widget(
                Paragraph::new(Line::styled(
                    t!("instances.processes_empty"),
                    Style::new().fg(theme.text_dim),
                ))
                .wrap(Wrap { trim: true }),
                inner,
            );
            return;
        }

        let [list_area, divider_area, detail_area] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(4),
        ])
        .areas(inner);

        let spinner = ctx.ui().spinner_frame();
        let items: Vec<ListItem> = sessions
            .iter()
            .map(|session| render_session_row(session, spinner, theme))
            .collect();
        self.list.set_area(list_area, items.len());
        let selected_idx = self.list.index().min(sessions.len() - 1);
        frame.render_stateful_widget(
            List::new(items).highlight_style(theme.selection_style()),
            list_area,
            self.list.state_mut(),
        );

        frame.render_widget(
            Paragraph::new("─".repeat(divider_area.width as usize))
                .style(Style::new().fg(theme.divider)),
            divider_area,
        );

        render_session_detail(&sessions[selected_idx], frame, detail_area, theme);
    }

    fn keybindings(&self) -> Vec<KeyHint> {
        vec![
            KeyHint::label("↑/↓", t!("common.browse")),
            KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("instances.open_log")),
            KeyHint::new(KeyChord::char('x'), t!("instances.stop_process")),
            KeyHint::new(KeyChord::char('n'), t!("instances.launch_another")),
            KeyHint::new(KeyChord::char('d'), t!("downloads.dismiss")),
            KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.return")),
        ]
    }
}

fn render_session_row(
    session: &LaunchSessionInfo,
    spinner: &str,
    theme: Theme,
) -> ListItem<'static> {
    let mut spans = Vec::new();
    match &session.phase {
        LaunchPhase::Preparing => {
            spans.push(Span::styled(
                format!("{spinner} {}  ", t!("instances.launching")),
                Style::new().fg(theme.accent),
            ));
        }
        LaunchPhase::Running {
            pid,
            started_at,
            uses_offline_server,
            ..
        } => {
            spans.push(Span::styled(
                format!("● {} ", t!("instances.status_running")),
                Style::new().fg(theme.success).add_modifier(Modifier::BOLD),
            ));
            if let Some(pid) = pid {
                spans.push(Span::styled(
                    format!("PID {pid}  "),
                    Style::new().fg(theme.text),
                ));
            }
            spans.push(Span::styled(
                format_uptime(*started_at),
                Style::new().fg(theme.text_dim),
            ));
            if *uses_offline_server {
                spans.push(Span::styled(
                    "  [OfflineAuth]",
                    Style::new().fg(theme.warning),
                ));
            }
        }
        LaunchPhase::Exited {
            status,
            duration_millis,
            killed,
            ..
        } => {
            let (badge, color) = if *killed {
                (
                    format!("■ {} ", t!("instances.status_stopped")),
                    theme.warning,
                )
            } else if status.contains("exit code: 0") || status.contains("exit status: 0") {
                (
                    format!("✓ {} ", t!("instances.status_exited")),
                    theme.text_dim,
                )
            } else {
                (
                    format!("✗ {} ", t!("instances.status_crashed")),
                    theme.danger,
                )
            };
            spans.push(Span::styled(badge, Style::new().fg(color)));
            spans.push(Span::styled(
                format!("{status} ({})", format_duration(*duration_millis)),
                Style::new().fg(theme.text_dim),
            ));
        }
        LaunchPhase::Failed(_) => {
            spans.push(Span::styled(
                format!("✗ {} ", t!("downloads.status_failed")),
                Style::new().fg(theme.danger),
            ));
        }
    }

    if let Some(account) = &session.account_name {
        spans.push(Span::styled(
            format!("  · {account}"),
            Style::new().fg(theme.text_muted),
        ));
    }

    ListItem::new(Line::from(spans))
}

fn render_session_detail(session: &LaunchSessionInfo, frame: &mut Frame, area: Rect, theme: Theme) {
    let lines = match &session.phase {
        LaunchPhase::Preparing => vec![Line::styled(
            t!("instances.launching"),
            Style::new().fg(theme.accent),
        )],
        LaunchPhase::Running {
            executable,
            log_path,
            ..
        } => vec![
            Line::styled(
                t!(
                    "instances.launched",
                    instance = session.instance_name.as_str(),
                    executable = executable.display()
                ),
                Style::new().fg(theme.success),
            ),
            Line::styled(
                t!("instances.log", path = log_path.display()),
                Style::new().fg(theme.text_dim),
            ),
        ],
        LaunchPhase::Exited {
            log_path,
            status,
            duration_millis,
            ..
        } => vec![
            Line::styled(
                t!(
                    "instances.process_exited",
                    status = status.as_str(),
                    duration = format_duration(*duration_millis)
                ),
                Style::new().fg(theme.text_dim),
            ),
            Line::styled(
                t!("instances.log", path = log_path.display()),
                Style::new().fg(theme.text_dim),
            ),
        ],
        LaunchPhase::Failed(error) => vec![Line::styled(
            t!("instances.failed", error = error.as_str()),
            Style::new().fg(theme.danger),
        )],
    };
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

fn format_uptime(started_at: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(started_at)
        .unwrap_or_default()
        .as_secs();
    if secs >= 3600 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}
