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
    app::config::{load_instance_config_sync, simplified_path},
    drivers,
    services::Services,
    t,
    theme::Theme,
};

pub(super) struct InstanceDetailsModal {
    instance: Instance,
    java: String,
    size_receiver: Receiver<Result<u64, String>>,
    size: Option<Result<u64, String>>,
    hits: HitMap<()>,
}

impl InstanceDetailsModal {
    pub(super) fn open(ctx: &Services, instance: Instance) -> Self {
        let config = ctx.config().snapshot();
        let java = match load_instance_config_sync(&config.storage_root, &instance.instance_name) {
            Err(error) => t!(
                "instances.details_config_error",
                error = format!("{error:#}")
            )
            .into_owned(),
            Ok(instance_config) => match instance_config
                .as_ref()
                .and_then(|config| config.runtime.path.as_ref())
            {
                Some(path) => simplified_path(path).display().to_string(),
                None => match instance_config
                    .as_ref()
                    .and_then(|config| config.runtime.java_major_version)
                {
                    Some(major) => t!("common.java_version", major = major).into_owned(),
                    None => match &config.java_runtime_path {
                        Some(path) => simplified_path(path).display().to_string(),
                        None => t!("common.automatic").into_owned(),
                    },
                },
            },
        };
        let path = instance.instance_root.clone();
        let redraw = ctx.ui().redraw().clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = directory_size(&path);
            if sender.send(result).is_ok() {
                redraw.trigger();
            }
        });
        Self {
            instance,
            java,
            size_receiver: receiver,
            size: None,
            hits: HitMap::new(),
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
        if self.size.is_none() {
            match self.size_receiver.try_recv() {
                Ok(result) => {
                    self.size = Some(result);
                    ModalOutcome::Handled
                }
                Err(TryRecvError::Empty) => ModalOutcome::Ignored,
                Err(TryRecvError::Disconnected) => {
                    self.size = Some(Err("disk usage worker stopped".to_owned()));
                    ModalOutcome::Handled
                }
            }
        } else {
            ModalOutcome::Ignored
        }
    }

    fn render(&mut self, ctx: &Services, frame: &mut Frame, area: Rect) {
        self.hits.clear();
        let theme = ctx.ui().theme();
        let popup = centered_popup(area, 72, 9);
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
        let loader = drivers::display_name(self.instance.driver.driver);
        let size = match &self.size {
            Some(Ok(bytes)) => format_bytes(*bytes),
            Some(Err(error)) => t!("instances.details_size_error", error = error).into_owned(),
            None => t!("instances.details_size_loading").into_owned(),
        };
        let lines = vec![
            detail_line(
                t!("instances.details_path"),
                self.instance.instance_root.display().to_string(),
                theme,
            ),
            detail_line(t!("instances.details_version"), version, theme),
            detail_line(t!("instances.details_loader"), loader, theme),
            detail_line(t!("instances.details_java"), self.java.clone(), theme),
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
