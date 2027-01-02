use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

use ratail::{InputEvent, KeyChord, KeyHint, Modal, ModalOutcome, MouseKind};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyModifiers},
    layout::{Constraint, Layout, Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    app::{
        logs::{self, LogAppend, LogBuffer, LogFile, LogLevel},
        shell::open_path,
    },
    services::Services,
    t,
    widgets::text_edit::{EditEvent, TextEdit},
};

use super::details::centered_popup;

const REFRESH_INTERVAL: Duration = Duration::from_millis(500);
const MAX_VIEW_BYTES: usize = 4 * 1024 * 1024;
const HORIZONTAL_SCROLL_STEP: usize = 8;
const MOUSE_SCROLL_STEP: usize = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum LevelFilter {
    #[default]
    All,
    WarnPlus,
    ErrorPlus,
}

impl LevelFilter {
    const fn next(self) -> Self {
        match self {
            Self::All => Self::WarnPlus,
            Self::WarnPlus => Self::ErrorPlus,
            Self::ErrorPlus => Self::All,
        }
    }

    fn matches(self, level: Option<LogLevel>) -> bool {
        match self {
            Self::All => true,
            Self::WarnPlus => matches!(
                level,
                Some(LogLevel::Warn | LogLevel::Error | LogLevel::Fatal)
            ),
            Self::ErrorPlus => matches!(level, Some(LogLevel::Error | LogLevel::Fatal)),
        }
    }

    fn label(self) -> Option<String> {
        match self {
            Self::All => None,
            Self::WarnPlus => Some(t!("instances.log_filter_warn").into_owned()),
            Self::ErrorPlus => Some(t!("instances.log_filter_error").into_owned()),
        }
    }
}

struct RenderRow {
    text: String,
    level: Option<LogLevel>,
}

struct Notice {
    text: String,
    danger: bool,
}

enum BufferState {
    Loading,
    Ready(LogBuffer),
    Failed(String),
}

enum WorkerReply {
    Initial {
        generation: u64,
        logs: Result<Vec<LogFile>, String>,
        selected: usize,
        streaming: bool,
        buffer: Result<LogBuffer, String>,
    },
    Loaded {
        generation: u64,
        streaming: bool,
        buffer: Result<LogBuffer, String>,
    },
    Appended {
        generation: u64,
        complete_after: bool,
        result: Result<LogAppend, String>,
    },
    Exported(Result<PathBuf, String>),
}

pub(super) struct LogViewerModal {
    instance_name: String,
    logs: Vec<LogFile>,
    selected: usize,
    buffer: BufferState,
    generation: u64,
    append_in_flight: bool,
    export_in_flight: bool,
    worker_rx: Receiver<WorkerReply>,
    worker_tx: mpsc::Sender<WorkerReply>,
    rows: Vec<RenderRow>,
    matched_lines: usize,
    rows_width: usize,
    rows_wrap: bool,
    rows_dirty: bool,
    vertical_scroll: usize,
    horizontal_scroll: usize,
    wrap: bool,
    follow_tail: bool,
    streaming: bool,
    level_filter: LevelFilter,
    query: String,
    search: Option<TextEdit>,
    visible_height: usize,
    visible_width: usize,
    log_area: Rect,
    last_refresh: Instant,
    notice: Option<Notice>,
}

impl LogViewerModal {
    pub(super) fn open(ctx: &Services, instance_name: String, active_log: Option<PathBuf>) -> Self {
        let (worker_tx, worker_rx) = mpsc::channel();
        let storage_root = ctx.config().snapshot().storage_root;
        let running_paths: Vec<PathBuf> = ctx
            .launch()
            .running_sessions_for(&instance_name)
            .into_iter()
            .filter_map(|s| s.phase.log_path().map(Path::to_path_buf))
            .collect();
        let redraw = ctx.ui().redraw().clone();
        let tx = worker_tx.clone();
        let name = instance_name.clone();

        std::thread::spawn(move || {
            let reply = match logs::list_logs(&storage_root, &name) {
                Err(error) => WorkerReply::Initial {
                    generation: 0,
                    logs: Err(format!("{error:#}")),
                    selected: 0,
                    streaming: false,
                    buffer: Err(format!("{error:#}")),
                },
                Ok(files) => {
                    if files.is_empty() {
                        WorkerReply::Initial {
                            generation: 0,
                            logs: Ok(files),
                            selected: 0,
                            streaming: false,
                            buffer: Err(t!("instances.no_log", instance = name).into_owned()),
                        }
                    } else {
                        let selected = active_log
                            .as_deref()
                            .and_then(|path| files.iter().position(|file| file.path == path))
                            .unwrap_or_else(|| files.len().saturating_sub(1));
                        let target_path = &files[selected].path;
                        let streaming = running_paths.iter().any(|p| p == target_path);
                        let buffer = LogBuffer::load(target_path, MAX_VIEW_BYTES, streaming)
                            .map_err(|error| format!("{error:#}"));
                        WorkerReply::Initial {
                            generation: 0,
                            logs: Ok(files),
                            selected,
                            streaming,
                            buffer,
                        }
                    }
                }
            };
            if tx.send(reply).is_ok() {
                redraw.trigger();
            }
        });

        Self {
            instance_name,
            logs: Vec::new(),
            selected: 0,
            buffer: BufferState::Loading,
            generation: 0,
            append_in_flight: false,
            export_in_flight: false,
            worker_rx,
            worker_tx,
            rows: Vec::new(),
            matched_lines: 0,
            rows_width: 0,
            rows_wrap: true,
            rows_dirty: true,
            vertical_scroll: usize::MAX,
            horizontal_scroll: 0,
            wrap: true,
            follow_tail: true,
            streaming: false,
            level_filter: LevelFilter::All,
            query: String::new(),
            search: None,
            visible_height: 1,
            visible_width: 1,
            log_area: Rect::ZERO,
            last_refresh: Instant::now(),
            notice: None,
        }
    }

    fn is_selected_running(&self, ctx: &Services) -> bool {
        let Some(file) = self.logs.get(self.selected) else {
            return false;
        };
        ctx.launch()
            .running_sessions_for(&self.instance_name)
            .iter()
            .any(|session| session.phase.log_path() == Some(file.path.as_path()))
    }

    fn spawn_load(&mut self, ctx: &Services, streaming: bool) {
        let Some(file) = self.logs.get(self.selected).cloned() else {
            self.buffer = BufferState::Failed(
                t!("instances.no_log", instance = self.instance_name.as_str()).into_owned(),
            );
            self.rows_dirty = true;
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.append_in_flight = false;
        self.buffer = BufferState::Loading;
        self.rows.clear();
        self.rows_dirty = true;
        self.last_refresh = Instant::now();

        let tx = self.worker_tx.clone();
        let redraw = ctx.ui().redraw().clone();
        std::thread::spawn(move || {
            let buffer = LogBuffer::load(&file.path, MAX_VIEW_BYTES, streaming)
                .map_err(|error| format!("{error:#}"));
            if tx
                .send(WorkerReply::Loaded {
                    generation,
                    streaming,
                    buffer,
                })
                .is_ok()
            {
                redraw.trigger();
            }
        });
    }

    fn spawn_append(&mut self, ctx: &Services, complete_after: bool) {
        if self.append_in_flight {
            return;
        }
        let Some(file) = self.logs.get(self.selected).cloned() else {
            return;
        };
        let BufferState::Ready(buffer) = &self.buffer else {
            return;
        };
        let offset = buffer.byte_offset();
        let generation = self.generation;
        let streaming = !complete_after;
        self.append_in_flight = true;
        self.last_refresh = Instant::now();

        let tx = self.worker_tx.clone();
        let redraw = ctx.ui().redraw().clone();
        std::thread::spawn(move || {
            let result = LogBuffer::read_append(&file.path, offset, MAX_VIEW_BYTES, streaming)
                .map_err(|error| format!("{error:#}"));
            if tx
                .send(WorkerReply::Appended {
                    generation,
                    complete_after,
                    result,
                })
                .is_ok()
            {
                redraw.trigger();
            }
        });
    }

    fn rebuild_rows_if_needed(&mut self) {
        let width = self.visible_width.max(1);
        if !self.rows_dirty && self.rows_width == width && self.rows_wrap == self.wrap {
            return;
        }

        let needle = self.query.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut matched_lines = 0usize;
        if let BufferState::Ready(buffer) = &self.buffer {
            for line in &buffer.lines {
                if !self.level_filter.matches(line.level) {
                    continue;
                }
                if !needle.is_empty() && !line.text.to_lowercase().contains(&needle) {
                    continue;
                }
                matched_lines += 1;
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
        self.matched_lines = matched_lines;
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

    fn switch_log(&mut self, ctx: &Services, offset: isize) -> bool {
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
        self.streaming = self.is_selected_running(ctx);
        self.follow_tail = self.streaming;
        self.vertical_scroll = usize::MAX;
        self.horizontal_scroll = 0;
        self.notice = None;
        self.spawn_load(ctx, self.streaming);
        true
    }

    fn export_current(&mut self, ctx: &Services) {
        if self.export_in_flight {
            return;
        }
        let Some(file) = self.logs.get(self.selected) else {
            return;
        };
        let path = file.path.clone();
        let redraw = ctx.ui().redraw().clone();
        let tx = self.worker_tx.clone();
        self.export_in_flight = true;
        self.notice = None;
        std::thread::spawn(move || {
            let result = logs::export_readable_log(&path).map_err(|error| format!("{error:#}"));
            if tx.send(WorkerReply::Exported(result)).is_ok() {
                redraw.trigger();
            }
        });
    }

    fn open_logs_folder(&mut self, ctx: &Services) {
        let dir = self
            .logs
            .get(self.selected)
            .and_then(|file| file.path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| {
                logs::log_directory(&ctx.config().snapshot().storage_root, &self.instance_name)
            });
        if let Err(error) = open_path(&dir) {
            self.notice = Some(Notice {
                text: error,
                danger: true,
            });
        }
    }

    fn drain_worker(&mut self) -> bool {
        let mut handled = false;
        loop {
            match self.worker_rx.try_recv() {
                Ok(WorkerReply::Initial {
                    generation,
                    logs,
                    selected,
                    streaming,
                    buffer,
                }) => {
                    if generation != self.generation {
                        continue;
                    }
                    match logs {
                        Ok(files) => {
                            self.logs = files;
                            self.selected = selected;
                            self.streaming = streaming;
                            self.follow_tail = streaming;
                            self.buffer = match buffer {
                                Ok(buf) => BufferState::Ready(buf),
                                Err(err) => BufferState::Failed(err),
                            };
                        }
                        Err(err) => {
                            self.buffer = BufferState::Failed(err);
                        }
                    }
                    self.rows_dirty = true;
                    self.vertical_scroll = usize::MAX;
                    handled = true;
                }
                Ok(WorkerReply::Loaded {
                    generation,
                    streaming,
                    buffer,
                }) => {
                    if generation != self.generation {
                        continue;
                    }
                    self.streaming = streaming;
                    self.follow_tail = streaming;
                    self.buffer = match buffer {
                        Ok(buf) => BufferState::Ready(buf),
                        Err(err) => BufferState::Failed(err),
                    };
                    self.rows_dirty = true;
                    self.vertical_scroll = usize::MAX;
                    handled = true;
                }
                Ok(WorkerReply::Appended {
                    generation,
                    complete_after,
                    result,
                }) => {
                    self.append_in_flight = false;
                    if generation != self.generation {
                        continue;
                    }
                    match result {
                        Ok(append) => {
                            if let BufferState::Ready(buffer) = &mut self.buffer {
                                let changed = buffer.apply_append(append);
                                if complete_after {
                                    buffer.complete();
                                    self.streaming = false;
                                }
                                if changed || complete_after {
                                    self.rows_dirty = true;
                                    if self.follow_tail {
                                        self.vertical_scroll = usize::MAX;
                                    }
                                    handled = true;
                                }
                            }
                        }
                        Err(err) => {
                            self.buffer = BufferState::Failed(err);
                            self.streaming = false;
                            self.rows_dirty = true;
                            handled = true;
                        }
                    }
                }
                Ok(WorkerReply::Exported(result)) => {
                    self.export_in_flight = false;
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
                    handled = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        handled
    }

    fn footer(&self, ctx: &Services, area: Rect, frame: &mut Frame) {
        let theme = ctx.ui().theme();
        if let Some(search) = &self.search {
            let prefix = "/ ";
            let budget = usize::from(area.width).saturating_sub(prefix.len() + 12);
            let line = Line::from(vec![
                Span::styled(prefix, Style::new().fg(theme.accent)),
                Span::raw(search.visible_display(budget)),
                Span::styled(
                    format!("  ({})", self.matched_lines),
                    Style::new().fg(theme.text_dim),
                ),
            ]);
            frame.render_widget(Paragraph::new(line), area);
            return;
        }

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
        if let Some(level_label) = self.level_filter.label() {
            parts.push(level_label);
        }
        if !self.query.trim().is_empty() {
            parts.push(format!("/{} ({})", self.query.trim(), self.matched_lines));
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
        if matches!(&self.buffer, BufferState::Ready(buffer) if buffer.truncated) {
            parts.push(t!("instances.log_truncated").into_owned());
        }
        let line = Line::styled(parts.join("  ·  "), Style::new().fg(theme.text_dim));
        frame.render_widget(Paragraph::new(line), area);
    }
}

impl Modal<Services> for LogViewerModal {
    type Value = ();

    fn on_input(&mut self, ctx: &Services, input: InputEvent) -> ModalOutcome<Self::Value> {
        if let Some(search) = self.search.as_mut() {
            return match search.handle_input(&input) {
                EditEvent::Changed => {
                    self.query = search.input().to_owned();
                    self.rows_dirty = true;
                    self.follow_tail = false;
                    self.vertical_scroll = 0;
                    ModalOutcome::Handled
                }
                EditEvent::Moved => ModalOutcome::Handled,
                EditEvent::Submit => {
                    self.search = None;
                    ModalOutcome::Handled
                }
                EditEvent::Cancel => {
                    self.search = None;
                    self.query.clear();
                    self.rows_dirty = true;
                    ModalOutcome::Handled
                }
                EditEvent::Unhandled => ModalOutcome::Handled,
            };
        }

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
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return ModalOutcome::Ignored;
        }
        self.notice = None;
        match key.code {
            KeyCode::Esc if !self.query.is_empty() => {
                self.query.clear();
                self.rows_dirty = true;
                ModalOutcome::Handled
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'Q') => ModalOutcome::Completed(()),
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll_up(1);
                ModalOutcome::Handled
            }
            KeyCode::Down | KeyCode::Char('j') => {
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
                self.follow_tail = self.is_selected_running(ctx);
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
                if self.switch_log(ctx, offset) {
                    ModalOutcome::Handled
                } else {
                    ModalOutcome::Ignored
                }
            }
            KeyCode::Char('/') => {
                self.search = Some(TextEdit::new(self.query.clone()));
                ModalOutcome::Handled
            }
            KeyCode::Char('f' | 'F') => {
                self.level_filter = self.level_filter.next();
                self.rows_dirty = true;
                self.follow_tail = false;
                self.vertical_scroll = 0;
                ModalOutcome::Handled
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
            KeyCode::Char('o' | 'O') => {
                self.open_logs_folder(ctx);
                ModalOutcome::Handled
            }
            _ => ModalOutcome::Ignored,
        }
    }

    fn poll(&mut self, ctx: &Services) -> ModalOutcome<Self::Value> {
        let mut handled = self.drain_worker();
        if matches!(self.buffer, BufferState::Loading) {
            return if handled {
                ModalOutcome::Handled
            } else {
                ModalOutcome::Ignored
            };
        }

        let running = self.is_selected_running(ctx);
        if running {
            self.streaming = true;
            ctx.ui().request_frame(REFRESH_INTERVAL);
        }

        if self.streaming && !running {
            // Process exited: trigger one final background flush immediately without waiting 500ms.
            self.spawn_append(ctx, true);
            handled = true;
        } else if self.streaming && self.last_refresh.elapsed() >= REFRESH_INTERVAL {
            self.spawn_append(ctx, false);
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
        if self.streaming && self.is_selected_running(ctx) {
            ctx.ui().request_frame(REFRESH_INTERVAL);
        }
        self.rebuild_rows_if_needed();
        self.clamp_scroll();

        match &self.buffer {
            BufferState::Loading => {
                frame.render_widget(
                    Paragraph::new(Line::styled(
                        format!("{} {}", ctx.ui().spinner_frame(), t!("common.loading")),
                        Style::new().fg(theme.text_dim),
                    )),
                    log_area,
                );
            }
            BufferState::Ready(_) => {
                if self.rows.is_empty()
                    && (!self.query.trim().is_empty() || self.level_filter != LevelFilter::All)
                {
                    frame.render_widget(
                        Paragraph::new(Line::styled(
                            t!("common.no_matches"),
                            Style::new().fg(theme.text_dim),
                        )),
                        log_area,
                    );
                } else {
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
            }
            BufferState::Failed(error) => frame.render_widget(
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
        if self.search.is_some() {
            return vec![
                KeyHint::new(KeyChord::plain(KeyCode::Enter), t!("common.search")),
                KeyHint::new(KeyChord::plain(KeyCode::Esc), t!("common.cancel")),
            ];
        }
        let mut hints = vec![
            KeyHint::label("↑/↓ PgUp/PgDn", t!("common.browse")),
            KeyHint::new(KeyChord::char('/'), t!("common.search")),
            KeyHint::new(KeyChord::char('f'), t!("instances.log_filter")),
        ];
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
        hints.push(KeyHint::new(KeyChord::char('o'), t!("common.open_folder")));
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
