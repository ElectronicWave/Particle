use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

use ratail::{InputEvent, KeyChord, KeyHint, Modal, ModalOutcome, MouseKind};
use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::{Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    app::logs::{self, LogBuffer, LogFile, LogLevel},
    services::Services,
    t,
};

use super::details::centered_popup;

const REFRESH_INTERVAL: Duration = Duration::from_millis(500);
const MAX_VIEW_BYTES: usize = 4 * 1024 * 1024;
const HORIZONTAL_SCROLL_STEP: usize = 8;
const MOUSE_SCROLL_STEP: usize = 3;

struct RenderRow {
    text: String,
    level: Option<LogLevel>,
}

struct Notice {
    text: String,
    danger: bool,
}

pub(super) struct LogViewerModal {
    instance_name: String,
    logs: Vec<LogFile>,
    selected: usize,
    buffer: Result<LogBuffer, String>,
    rows: Vec<RenderRow>,
    rows_width: usize,
    rows_wrap: bool,
    rows_dirty: bool,
    vertical_scroll: usize,
    horizontal_scroll: usize,
    wrap: bool,
    follow_tail: bool,
    streaming: bool,
    visible_height: usize,
    visible_width: usize,
    log_area: Rect,
    last_refresh: Instant,
    notice: Option<Notice>,
    export_receiver: Option<Receiver<Result<PathBuf, String>>>,
}

impl LogViewerModal {
    pub(super) fn open(
        instance_name: String,
        logs: Vec<LogFile>,
        active_log: Option<&Path>,
        running: bool,
    ) -> Self {
        let selected = active_log
            .and_then(|path| logs.iter().position(|file| file.path == path))
            .unwrap_or_else(|| logs.len().saturating_sub(1));
        let streaming = running && selected + 1 == logs.len();
        let buffer = match logs.get(selected) {
            Some(file) => LogBuffer::load(&file.path, MAX_VIEW_BYTES, streaming)
                .map_err(|error| format!("{error:#}")),
            None => Err("no launch log is available".to_owned()),
        };
        Self {
            instance_name,
            logs,
            selected,
            buffer,
            rows: Vec::new(),
            rows_width: 0,
            rows_wrap: true,
            rows_dirty: true,
            vertical_scroll: usize::MAX,
            horizontal_scroll: 0,
            wrap: true,
            follow_tail: streaming,
            streaming,
            visible_height: 1,
            visible_width: 1,
            log_area: Rect::ZERO,
            last_refresh: Instant::now(),
            notice: None,
            export_receiver: None,
        }
    }

    fn rebuild_rows_if_needed(&mut self) {
        let width = self.visible_width.max(1);
        if !self.rows_dirty && self.rows_width == width && self.rows_wrap == self.wrap {
            return;
        }

        let mut rows = Vec::new();
        if let Ok(buffer) = &self.buffer {
            for line in &buffer.lines {
                if self.wrap {
                    for text in wrap_text(&line.text, width) {
                        rows.push(RenderRow {
                            text,
                            level: line.level,
                        });
                    }
                } else {
                    rows.push(RenderRow {
                        text: line.text.clone(),
                        level: line.level,
                    });
                }
            }
        }
        self.rows = rows;
        self.rows_width = width;
        self.rows_wrap = self.wrap;
        self.rows_dirty = false;
    }

    fn max_vertical_scroll(&self) -> usize {
        self.rows.len().saturating_sub(self.visible_height.max(1))
    }

    fn max_horizontal_scroll(&self) -> usize {
        if self.wrap {
            return 0;
        }
        self.rows
            .iter()
            .map(|row| UnicodeWidthStr::width(row.text.as_str()))
            .max()
            .unwrap_or(0)
            .saturating_sub(self.visible_width.max(1))
    }

    fn clamp_scroll(&mut self) {
        let max_vertical = self.max_vertical_scroll();
        if self.follow_tail {
            self.vertical_scroll = max_vertical;
        } else {
            self.vertical_scroll = self.vertical_scroll.min(max_vertical);
        }
        self.horizontal_scroll = self.horizontal_scroll.min(self.max_horizontal_scroll());
    }

    fn scroll_up(&mut self, amount: usize) {
        self.follow_tail = false;
        let max_vertical = self.max_vertical_scroll();
        self.vertical_scroll = self
            .vertical_scroll
            .min(max_vertical)
            .saturating_sub(amount);
    }

    fn scroll_down(&mut self, amount: usize) {
        let max_vertical = self.max_vertical_scroll();
        self.vertical_scroll = self
            .vertical_scroll
            .min(max_vertical)
            .saturating_add(amount)
            .min(max_vertical);
        if self.streaming && self.vertical_scroll == max_vertical {
            self.follow_tail = true;
        }
    }

    fn reload(&mut self, streaming: bool) {
        self.buffer = match self.logs.get(self.selected) {
            Some(file) => LogBuffer::load(&file.path, MAX_VIEW_BYTES, streaming)
                .map_err(|error| format!("{error:#}")),
            None => Err("no launch log is available".to_owned()),
        };
        self.rows_dirty = true;
        self.last_refresh = Instant::now();
    }

    fn switch_log(&mut self, offset: isize, running: bool) -> bool {
        if self.logs.is_empty() {
            return false;
        }
        let next = if offset < 0 {
            self.selected.saturating_sub(offset.unsigned_abs())
        } else {
            self.selected
                .saturating_add(offset.unsigned_abs())
                .min(self.logs.len().saturating_sub(1))
        };
        if next == self.selected {
            return false;
        }
        self.selected = next;
        self.streaming = running && self.selected + 1 == self.logs.len();
        self.follow_tail = self.streaming;
        self.vertical_scroll = usize::MAX;
        self.horizontal_scroll = 0;
        self.notice = None;
        self.reload(self.streaming);
        true
    }

    fn export_current(&mut self, ctx: &Services) {
        if self.export_receiver.is_some() {
            return;
        }
        let Some(file) = self.logs.get(self.selected) else {
            return;
        };
        let path = file.path.clone();
        let redraw = ctx.ui().redraw().clone();
        let (sender, receiver) = mpsc::channel();
        self.export_receiver = Some(receiver);
        self.notice = None;
        std::thread::spawn(move || {
            let result = logs::export_readable_log(&path).map_err(|error| format!("{error:#}"));
            if sender.send(result).is_ok() {
                redraw.trigger();
            }
        });
    }

    fn poll_export(&mut self) -> bool {
        let Some(receiver) = &self.export_receiver else {
            return false;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.export_receiver = None;
                self.notice = Some(match result {
                    Ok(path) => Notice {
                        text: t!("instances.log_exported", path = path.display().to_string())
                            .into_owned(),
                        danger: false,
                    },
                    Err(error) => Notice {
                        text: t!("instances.log_export_failed", error = error).into_owned(),
                        danger: true,
                    },
                });
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                self.export_receiver = None;
                self.notice = Some(Notice {
                    text: t!(
                        "instances.log_export_failed",
                        error = t!("instances.log_export_worker_stopped")
                    )
                    .into_owned(),
                    danger: true,
                });
                true
            }
        }
    }

    fn footer(&self, ctx: &Services, area: Rect, frame: &mut Frame) {
        let theme = ctx.ui().theme();
        if let Some(notice) = &self.notice {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    notice.text.clone(),
                    Style::new().fg(if notice.danger {
                        theme.danger
                    } else {
                        theme.success
                    }),
                )),
                area,
            );
            return;
        }

        let mut parts = Vec::new();
        if let Some(file) = self.logs.get(self.selected) {
            parts.push(format!("{}/{}", self.selected + 1, self.logs.len()));
            parts.push(file.display_time.clone());
        }
        if self.streaming {
            parts.push(
                if self.follow_tail {
                    t!("instances.log_following")
                } else {
                    t!("instances.log_paused")
                }
                .into_owned(),
            );
        }
        if self.wrap {
            parts.push(t!("instances.log_wrap_on").into_owned());
        } else {
            parts.push(format!(
                "{} {}",
                t!("instances.log_wrap_off"),
                self.horizontal_scroll
            ));
        }
        if matches!(&self.buffer, Ok(buffer) if buffer.truncated) {
            parts.push(t!("instances.log_truncated").into_owned());
        }
        let line = Line::styled(parts.join("  ·  "), Style::new().fg(theme.text_dim));
        frame.render_widget(Paragraph::new(line), area);
    }
}

impl Modal<Services> for LogViewerModal {
    type Value = ();

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> ModalOutcome<Self::Value> {
        if let InputEvent::Mouse(mouse) = input {
            if !self
                .log_area
                .contains(Position::new(mouse.column, mouse.row))
            {
                return ModalOutcome::Ignored;
            }
            match mouse.kind {
                MouseKind::ScrollUp => {
                    self.notice = None;
                    self.scroll_up(MOUSE_SCROLL_STEP);
                    return ModalOutcome::Handled;
                }
                MouseKind::ScrollDown => {
                    self.notice = None;
                    self.scroll_down(MOUSE_SCROLL_STEP);
                    return ModalOutcome::Handled;
                }
                MouseKind::ScrollLeft if !self.wrap => {
                    self.notice = None;
                    self.horizontal_scroll = self
                        .horizontal_scroll
                        .saturating_sub(HORIZONTAL_SCROLL_STEP);
                    return ModalOutcome::Handled;
                }
                MouseKind::ScrollRight if !self.wrap => {
                    self.notice = None;
                    let max_horizontal = self.max_horizontal_scroll();
                    self.horizontal_scroll = self
                        .horizontal_scroll
                        .saturating_add(HORIZONTAL_SCROLL_STEP)
                        .min(max_horizontal);
                    return ModalOutcome::Handled;
                }
                _ => return ModalOutcome::Ignored,
            }
        }
        let Some(key) = input.key() else {
            return ModalOutcome::Ignored;
        };
        self.notice = None;
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'Q') => ModalOutcome::Completed(()),
            KeyCode::Up => {
                self.scroll_up(1);
                ModalOutcome::Handled
            }
            KeyCode::Down => {
                self.scroll_down(1);
                ModalOutcome::Handled
            }
            KeyCode::PageUp => {
                self.scroll_up(self.visible_height.saturating_sub(1).max(1));
                ModalOutcome::Handled
            }
            KeyCode::PageDown => {
                self.scroll_down(self.visible_height.saturating_sub(1).max(1));
                ModalOutcome::Handled
            }
            KeyCode::Home => {
                self.follow_tail = false;
                self.vertical_scroll = 0;
                ModalOutcome::Handled
            }
            KeyCode::End => {
                let running = ctx.launch().is_running(&self.instance_name);
                self.follow_tail = running && self.selected + 1 == self.logs.len();
                self.vertical_scroll = usize::MAX;
                ModalOutcome::Handled
            }
            KeyCode::Left if !self.wrap => {
                self.horizontal_scroll = self
                    .horizontal_scroll
                    .saturating_sub(HORIZONTAL_SCROLL_STEP);
                ModalOutcome::Handled
            }
            KeyCode::Right if !self.wrap => {
                let max_horizontal = self.max_horizontal_scroll();
                self.horizontal_scroll = self
                    .horizontal_scroll
                    .saturating_add(HORIZONTAL_SCROLL_STEP)
                    .min(max_horizontal);
                ModalOutcome::Handled
            }
            KeyCode::Char('[') | KeyCode::Char(']') => {
                let offset = if key.code == KeyCode::Char('[') {
                    -1
                } else {
                    1
                };
                let running = ctx.launch().is_running(&self.instance_name);
                if self.switch_log(offset, running) {
                    ModalOutcome::Handled
                } else {
                    ModalOutcome::Ignored
                }
            }
            KeyCode::Char('w' | 'W') => {
                self.wrap = !self.wrap;
                if self.wrap {
                    self.horizontal_scroll = 0;
                }
                self.rows_dirty = true;
                if self.follow_tail {
                    self.vertical_scroll = usize::MAX;
                }
                ModalOutcome::Handled
            }
            KeyCode::Char('e' | 'E') => {
                self.export_current(ctx);
                ModalOutcome::Handled
            }
            _ => ModalOutcome::Ignored,
        }
    }

    fn poll(&mut self, ctx: &Services) -> ModalOutcome<Self::Value> {
        let mut handled = self.poll_export();
        let running = ctx.launch().is_running(&self.instance_name);
        let latest = self.selected + 1 == self.logs.len();
        if latest && running {
            ctx.ui().request_frame(REFRESH_INTERVAL);
        }
        if !latest || (!self.streaming && !running) {
            return if handled {
                ModalOutcome::Handled
            } else {
                ModalOutcome::Ignored
            };
        }
        if self.last_refresh.elapsed() < REFRESH_INTERVAL {
            return if handled {
                ModalOutcome::Handled
            } else {
                ModalOutcome::Ignored
            };
        }
        self.last_refresh = Instant::now();
        let was_streaming = self.streaming;
        self.streaming = running;

        let Some(file) = self.logs.get(self.selected).cloned() else {
            return if handled {
                ModalOutcome::Handled
            } else {
                ModalOutcome::Ignored
            };
        };
        let append_result = self
            .buffer
            .as_mut()
            .ok()
            .map(|buffer| buffer.append(&file.path));
        let mut changed = false;
        match append_result {
            Some(Ok(true)) => {
                changed = true;
            }
            Some(Ok(false)) => {}
            Some(Err(error)) => {
                self.buffer = Err(format!("{error:#}"));
                self.rows_dirty = true;
                return ModalOutcome::Handled;
            }
            None => {
                return if handled {
                    ModalOutcome::Handled
                } else {
                    ModalOutcome::Ignored
                };
            }
        }
        if was_streaming && !running {
            if let Ok(buffer) = self.buffer.as_mut() {
                buffer.complete();
            }
            self.rows_dirty = true;
            handled = true;
        }
        if changed {
            self.rows_dirty = true;
            if self.follow_tail {
                self.vertical_scroll = usize::MAX;
            }
            handled = true;
        }
        if handled {
            ModalOutcome::Handled
        } else {
            ModalOutcome::Ignored
        }
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, area: Rect) {
        let theme = ctx.ui().theme();
        let popup = centered_popup(area, area.width.saturating_sub(4).max(1), area.height);
        frame.render_widget(Clear, popup);

        let title = match self.logs.get(self.selected) {
            Some(file) => format!(
                " {} — {} · {} ({}/{}) ",
                t!("instances.log_viewer"),
                self.instance_name,
                file.display_time,
                self.selected + 1,
                self.logs.len()
            ),
            None => format!(" {} — {} ", t!("instances.log_viewer"), self.instance_name),
        };
        let block = Block::default()
            .title(title)
            .title_style(Style::new().fg(theme.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(theme.border_focused));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);

        let [log_area, footer_area] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(inner);
        self.log_area = log_area;
        self.visible_height = usize::from(log_area.height.max(1));
        self.visible_width = usize::from(log_area.width.max(1));
        if self.streaming
            && self.selected + 1 == self.logs.len()
            && ctx.launch().is_running(&self.instance_name)
        {
            ctx.ui().request_frame(REFRESH_INTERVAL);
        }
        self.rebuild_rows_if_needed();
        self.clamp_scroll();

        match &self.buffer {
            Ok(_) => {
                let horizontal = if self.wrap {
                    0
                } else {
                    u16::try_from(self.horizontal_scroll).unwrap_or(u16::MAX)
                };
                let lines = self
                    .rows
                    .iter()
                    .skip(self.vertical_scroll)
                    .take(self.visible_height)
                    .map(|row| {
                        let style = match row.level {
                            Some(LogLevel::Fatal) => {
                                Style::new().fg(theme.danger).add_modifier(Modifier::BOLD)
                            }
                            Some(LogLevel::Error) => Style::new().fg(theme.danger),
                            Some(LogLevel::Warn) => Style::new().fg(theme.warning),
                            Some(LogLevel::Info) => Style::new().fg(theme.info),
                            Some(LogLevel::Debug | LogLevel::Trace) => {
                                Style::new().fg(theme.text_dim)
                            }
                            _ => Style::new(),
                        };
                        Line::styled(row.text.clone(), style)
                    })
                    .collect::<Vec<_>>();
                frame.render_widget(Paragraph::new(lines).scroll((0, horizontal)), log_area);
            }
            Err(error) => frame.render_widget(
                Paragraph::new(Line::styled(
                    t!("instances.log_read_failed", error = error.as_str()),
                    Style::new().fg(theme.danger),
                ))
                .wrap(Wrap { trim: true }),
                log_area,
            ),
        }
        self.footer(ctx, footer_area, frame);
    }

    fn keybindings(&self) -> Vec<KeyHint> {
        let mut hints = vec![KeyHint::label("↑/↓ PgUp/PgDn", t!("common.browse"))];
        if !self.wrap {
            hints.push(KeyHint::label("←/→", t!("instances.log_horizontal_scroll")));
        }
        if self.logs.len() > 1 {
            hints.push(KeyHint::label("[ / ]", t!("instances.log_switch")));
        }
        hints.push(KeyHint::new(
            KeyChord::char('w'),
            t!("instances.log_toggle_wrap"),
        ));
        hints.push(KeyHint::new(
            KeyChord::char('e'),
            t!("instances.log_export"),
        ));
        hints.push(KeyHint::new(
            KeyChord::plain(KeyCode::Esc),
            t!("common.return"),
        ));
        hints
    }
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut current = String::new();
    let mut current_width = 0usize;
    for character in text.chars() {
        let character_width = UnicodeWidthChar::width(character).unwrap_or(0);
        if !current.is_empty() && current_width.saturating_add(character_width) > width {
            rows.push(std::mem::take(&mut current));
            current_width = 0;
        }
        current.push(character);
        current_width = current_width.saturating_add(character_width);
    }
    rows.push(current);
    rows
}
