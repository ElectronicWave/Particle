use ratail::{HitMap, KeyChord, KeyHint};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Widget},
};
use unicode_width::UnicodeWidthStr;

use crate::{services::Services, t};

pub fn render(
    ctx: &Services,
    hints: &[KeyHint],
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap<KeyChord>,
) {
    let theme = ctx.ui().theme();
    if ctx.ui().is_quit_warning_active() {
        let warning = if ctx.install().has_running() && ctx.launch().has_offline_server_running() {
            t!("common.quit_warn_both")
        } else if ctx.install().has_running() {
            t!("common.quit_warn_downloads")
        } else {
            t!("common.quit_warn_offline_auth")
        };
        hits.register(area, KeyChord::ctrl('q'));
        Paragraph::new(Line::styled(
            warning,
            Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
        ))
        .render(area, buf);
        return;
    }
    let mut spans = Vec::new();
    let mut x = area.x;
    let right = area.right();

    for (index, hint) in hints.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
            x = x.saturating_add(2);
        }

        let key_text = format!("[{}]", hint.display());
        let desc_text = format!(" {}", hint.description);
        let item_width = (UnicodeWidthStr::width(key_text.as_str())
            + UnicodeWidthStr::width(desc_text.as_str())) as u16;
        let width = item_width.min(right.saturating_sub(x));
        if width > 0
            && let Some(chord) = hint.chord
        {
            hits.register(Rect::new(x, area.y, width, 1), chord);
        }
        x = x.saturating_add(width);

        spans.push(Span::styled(
            key_text,
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(desc_text, Style::new().fg(theme.text_muted)));
    }

    Paragraph::new(Line::from(spans)).render(area, buf);
}
