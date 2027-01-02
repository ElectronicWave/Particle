use ratail::{SnapshotStatus, SnapshotView};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::Line,
    widgets::{Paragraph, Widget, Wrap},
};

use crate::services::Services;
use crate::t;
use crate::widgets::spinner;

pub fn render_message(frame: &mut Frame, area: Rect, message: &str) {
    Paragraph::new(message)
        .centered()
        .wrap(Wrap { trim: false })
        .render(area, frame.buffer_mut());
}

pub fn render_loading(ctx: &Services, frame: &mut Frame, area: Rect, message: &str) {
    ctx.ui().request_frame(spinner::INTERVAL);
    let line = Line::raw(format!("{} {message}", spinner::frame()));
    frame.render_widget(Paragraph::new(line).centered(), area);
}

fn prepare_snapshot_area(
    ctx: &Services,
    status: SnapshotStatus,
    has_data: bool,
    error: Option<&anyhow::Error>,
    loading: &str,
    frame: &mut Frame,
    area: Rect,
) -> Option<Rect> {
    let theme = ctx.ui().theme();
    match (has_data, error) {
        (true, Some(error)) => {
            let [error_area, body_area] =
                Layout::vertical([Constraint::Length(2), Constraint::Fill(1)]).areas(area);
            frame.render_widget(
                Paragraph::new(Line::styled(
                    t!("common.error", error = format!("{error:#}")),
                    Style::new().fg(theme.danger),
                ))
                .wrap(Wrap { trim: true }),
                error_area,
            );
            Some(body_area)
        }
        (true, None) if status == SnapshotStatus::Loading => {
            ctx.ui().request_frame(spinner::INTERVAL);
            let [busy_area, body_area] =
                Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
            frame.render_widget(
                Paragraph::new(Line::styled(
                    format!("{} {loading}", spinner::frame()),
                    Style::new().fg(theme.text_dim),
                )),
                busy_area,
            );
            Some(body_area)
        }
        (true, None) => Some(area),
        (false, Some(error)) => {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    t!("common.error", error = format!("{error:#}")),
                    Style::new().fg(theme.danger),
                ))
                .centered()
                .wrap(Wrap { trim: true }),
                area,
            );
            None
        }
        (false, None) if status == SnapshotStatus::Cancelled => {
            render_message(frame, area, &t!("common.cancelled"));
            None
        }
        (false, None) => {
            render_loading(ctx, frame, area, loading);
            None
        }
    }
}

pub fn render_snapshot<T, F>(
    ctx: &Services,
    view: &SnapshotView<'_, T, anyhow::Error>,
    loading: &str,
    frame: &mut Frame,
    area: Rect,
    render_data: F,
) where
    F: FnOnce(&T, &mut Frame, Rect),
{
    let error = view.error.map(|error| error.as_ref());
    if let Some(body_area) = prepare_snapshot_area(
        ctx,
        view.status,
        view.data.is_some(),
        error,
        loading,
        frame,
        area,
    ) && let Some(data) = view.data
    {
        render_data(data, frame, body_area);
    }
}
