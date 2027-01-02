use std::{
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
};

use elemental::launcher::Instance;
use ratail::{HitMap, InputEvent, KeyChord, KeyHint, Modal, ModalOutcome, MouseKind};
use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    app::config::{InstanceConfig, load_instance_config, simplified_path},
    drivers,
    services::Services,
    t,
    theme::Theme,
};

enum DetailUpdate {
    Config(Box<Result<Option<InstanceConfig>, String>>),
    Size(Result<u64, String>),
}

pub(super) struct InstanceDetailsModal {
    instance: Instance,
    updates: Receiver<DetailUpdate>,
    config: Option<Result<Option<InstanceConfig>, String>>,
    size: Option<Result<u64, String>>,
    hits: HitMap<()>,
}

impl InstanceDetailsModal {
    pub(super) fn open(ctx: &Services, instance: Instance) -> Self {
        let storage_root = ctx.config().snapshot().storage_root;
        let instance_name = instance.instance_name.clone();
        let path = instance.instance_root.clone();
        let (sender, receiver) = mpsc::channel();

        let cfg_sender = sender.clone();
        let cfg_redraw = ctx.ui().redraw().clone();
        tokio::spawn(async move {
            let result = load_instance_config(&storage_root, &instance_name)
                .await
                .map_err(|error| format!("{error:#}"));
            if cfg_sender
                .send(DetailUpdate::Config(Box::new(result)))
                .is_ok()
            {
                cfg_redraw.trigger();
            }
        });

        let size_redraw = ctx.ui().redraw().clone();
        std::thread::spawn(move || {
            let result = directory_size(&path);
            if sender.send(DetailUpdate::Size(result)).is_ok() {
                size_redraw.trigger();
            }
        });

        Self {
            instance,
            updates: receiver,
            config: None,
            size: None,
            hits: HitMap::new(),
        }
    }

    fn resolve_java(&self, ctx: &Services) -> String {
        let global = ctx.config().snapshot();
        match &self.config {
            None => format!("{} {}", ctx.ui().spinner_frame(), t!("common.loading")),
            Some(Err(error)) => {
                t!("instances.details_config_error", error = error.as_str()).into_owned()
            }
            Some(Ok(instance_config)) => match instance_config
                .as_ref()
                .and_then(|cfg| cfg.runtime.path.as_ref())
            {
                Some(path) => simplified_path(path).display().to_string(),
                None => match instance_config
                    .as_ref()
                    .and_then(|cfg| cfg.runtime.java_major_version)
                {
                    Some(major) => t!("common.java_version", major = major).into_owned(),
                    None => match &global.java_runtime_path {
                        Some(path) => simplified_path(path).display().to_string(),
                        None => t!("common.automatic").into_owned(),
                    },
                },
            },
        }
    }

    fn resolve_account(&self, ctx: &Services) -> String {
        match &self.config {
            None => format!("{} {}", ctx.ui().spinner_frame(), t!("common.loading")),
            Some(Err(_)) => t!("instances.inherit_global").into_owned(),
            Some(Ok(instance_config)) => {
                let Some(account_id) = instance_config.as_ref().and_then(|cfg| cfg.account_id)
                else {
                    return t!("instances.inherit_global").into_owned();
                };
                ctx.accounts()
                    .state()
                    .snapshot()
                    .view()
                    .data
                    .and_then(|state| state.accounts.iter().find(|acc| acc.id == account_id))
                    .map(|acc| format!("{} ({})", acc.name, acc.authorizer_label()))
                    .unwrap_or_else(|| account_id.to_string())
            }
        }
    }

    fn resolve_memory(&self) -> String {
        match &self.config {
            None => t!("common.loading").into_owned(),
            Some(Err(_)) => t!("instances.inherit_global").into_owned(),
            Some(Ok(instance_config)) => {
                let min = instance_config.as_ref().and_then(|c| c.launch.heap_min_mb);
                let max = instance_config.as_ref().and_then(|c| c.launch.heap_max_mb);
                match (min, max) {
                    (Some(min), Some(max)) => format!("{min}–{max} MB"),
                    (Some(min), None) => format!(">= {min} MB"),
                    (None, Some(max)) => format!("<= {max} MB"),
                    (None, None) => t!("instances.inherit_global").into_owned(),
                }
            }
        }
    }
}

impl Modal<Services> for InstanceDetailsModal {
    type Value = ();

    fn on_input(&mut self, _ctx: &Services, input: InputEvent) -> ModalOutcome<Self::Value> {
        if let InputEvent::Mouse(mouse) = input {
            return match (self.hits.hit_mouse_copied(mouse), mouse.kind) {
                (None, MouseKind::Click | MouseKind::RightClick) => ModalOutcome::Completed(()),
                _ => ModalOutcome::Handled,
            };
        }
        match input.key().map(|key| key.code) {
            Some(KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q' | 'Q')) => {
                ModalOutcome::Completed(())
            }
            _ => ModalOutcome::Ignored,
        }
    }

    fn poll(&mut self, _ctx: &Services) -> ModalOutcome<Self::Value> {
        let mut changed = false;
        loop {
            match self.updates.try_recv() {
                Ok(DetailUpdate::Config(result)) => {
                    self.config = Some(*result);
                    changed = true;
                }
                Ok(DetailUpdate::Size(result)) => {
                    self.size = Some(result);
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if self.size.is_none() {
                        self.size = Some(Err("disk usage worker stopped".to_owned()));
                        changed = true;
                    }
                    if self.config.is_none() {
                        self.config = Some(Ok(None));
                        changed = true;
                    }
                    break;
                }
            }
        }
        if changed {
            ModalOutcome::Handled
        } else {
            ModalOutcome::Ignored
        }
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        let theme = ctx.ui().theme();
        let popup = centered_popup(area, 76, 13);
        frame.render_widget(Clear, popup);
        let block = Block::default()
            .title(format!(" {} ", self.instance.instance_name))
            .title_style(Style::new().fg(theme.accent).add_modifier(Modifier::BOLD))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(theme.border_focused))
            .padding(Padding::new(2, 2, 1, 1));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        self.hits.register(popup, ());

        let version = self
            .instance
            .driver
            .game_version
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| t!("common.unknown_version").into_owned());
        let loader = match &self.instance.driver.driver_version {
            Some(ver) => format!(
                "{} {ver}",
                drivers::display_name(self.instance.driver.driver)
            ),
            None => drivers::display_name(self.instance.driver.driver).into_owned(),
        };
        let running_count = ctx.launch().running_count(&self.instance.instance_name);
        let status = if running_count > 0 {
            t!("home.running", count = running_count).into_owned()
        } else {
            t!("instances.status_idle").into_owned()
        };
        let size = match &self.size {
            Some(Ok(bytes)) => format_bytes(*bytes),
            Some(Err(error)) => t!("instances.details_size_error", error = error).into_owned(),
            None => format!(
                "{} {}",
                ctx.ui().spinner_frame(),
                t!("instances.details_size_loading")
            ),
        };
        let lines = vec![
            detail_line(
                t!("instances.details_path"),
                self.instance.instance_root.display().to_string(),
                theme,
            ),
            detail_line(t!("instances.details_version"), version, theme),
            detail_line(t!("instances.details_loader"), loader, theme),
            detail_line(t!("instances.details_status"), status, theme),
            detail_line(
                t!("instances.details_account"),
                self.resolve_account(ctx),
                theme,
            ),
            detail_line(t!("instances.details_java"), self.resolve_java(ctx), theme),
            detail_line(t!("instances.details_memory"), self.resolve_memory(), theme),
            detail_line(t!("instances.details_size"), size, theme),
        ];
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
    }

    fn keybindings(&self) -> Vec<KeyHint> {
        vec![KeyHint::new(
            KeyChord::plain(KeyCode::Esc),
            t!("common.return"),
        )]
    }
}

pub(super) fn centered_popup(area: Rect, preferred_width: u16, preferred_height: u16) -> Rect {
    let width = preferred_width.min(area.width);
    let height = preferred_height.min(area.height);
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

fn detail_line<'a>(label: impl Into<String>, value: impl Into<String>, theme: Theme) -> Line<'a> {
    const LABEL_WIDTH: usize = 16;
    let label = label.into();
    let padding = LABEL_WIDTH.saturating_sub(UnicodeWidthStr::width(label.as_str()));
    Line::from(vec![
        Span::styled(
            format!("{label}{}", " ".repeat(padding)),
            Style::new().fg(theme.text_dim),
        ),
        Span::raw(value.into()),
    ])
}

fn directory_size(path: &Path) -> Result<u64, String> {
    let mut total = 0u64;
    let mut pending = vec![path.to_path_buf()];
    while let Some(next) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&next)
            .map_err(|error| format!("failed to inspect {}: {error}", next.display()))?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            let entries = std::fs::read_dir(&next)
                .map_err(|error| format!("failed to list {}: {error}", next.display()))?;
            for entry in entries {
                pending.push(
                    entry
                        .map_err(|error| {
                            format!("failed to read entry in {}: {error}", next.display())
                        })?
                        .path(),
                );
            }
        } else {
            total = total.saturating_add(metadata.len());
        }
    }
    Ok(total)
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
