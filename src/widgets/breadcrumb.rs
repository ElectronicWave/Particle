use ratail::HitMap;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Widget},
};
use unicode_width::UnicodeWidthStr;

use crate::theme::Theme;

const SEPARATOR: &str = " › ";
const SEPARATOR_WIDTH: usize = 3;
const ELLIPSIS: &str = "…";
const ELLIPSIS_WIDTH: usize = 1;

/// A single-line breadcrumb trail whose ancestor segments are clickable.
///
/// When the full trail exceeds `area.width`, leading segments are collapsed
/// behind `… › ` so the rightmost segments stay visible.
pub struct Breadcrumb<'a> {
    theme: Theme,
    segments: &'a [&'a str],
}

impl<'a> Breadcrumb<'a> {
    pub fn new(theme: Theme, segments: &'a [&'a str]) -> Self {
        Self { theme, segments }
    }

    /// Registers hit regions for all clickable ancestor segments (every segment
    /// except the final active segment), mapping each hit to its segment index.
    pub fn register_hits<T>(
        &self,
        area: Rect,
        hits: &mut HitMap<T>,
        mut make_id: impl FnMut(usize) -> T,
    ) {
        if self.segments.len() <= 1 || area.is_empty() {
            return;
        }

        let (start, clipped) = visible_start(self.segments, area.width as usize);
        let mut x = area.x;
        let right = area.right();

        if clipped {
            x = x.saturating_add((ELLIPSIS_WIDTH + SEPARATOR_WIDTH) as u16);
        }

        let last_index = self.segments.len() - 1;
        for (offset, segment) in self.segments[start..].iter().enumerate() {
            let index = start + offset;
            if offset > 0 {
                x = x.saturating_add(SEPARATOR_WIDTH as u16);
            }
            let seg_width = UnicodeWidthStr::width(*segment) as u16;
            let width = seg_width.min(right.saturating_sub(x));
            if width == 0 {
                break;
            }
            if index < last_index {
                hits.register(Rect::new(x, area.y, width, 1), make_id(index));
            }
            x = x.saturating_add(width);
        }
    }
}

impl Widget for Breadcrumb<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if self.segments.is_empty() || area.is_empty() {
            return;
        }

        let (start, clipped) = visible_start(self.segments, area.width as usize);
        let sep_style = Style::new().fg(self.theme.text_dim);
        let ancestor_style = Style::new()
            .fg(self.theme.accent)
            .add_modifier(Modifier::BOLD);
        let current_style = Style::new().fg(self.theme.text_dim);

        let mut spans = Vec::new();
        if clipped {
            spans.push(Span::styled(ELLIPSIS, sep_style));
            spans.push(Span::styled(SEPARATOR, sep_style));
        }

        let last_index = self.segments.len() - 1;
        for (offset, segment) in self.segments[start..].iter().enumerate() {
            let index = start + offset;
            if offset > 0 {
                spans.push(Span::styled(SEPARATOR, sep_style));
            }
            let style = if index < last_index {
                ancestor_style
            } else {
                current_style
            };
            spans.push(Span::styled((*segment).to_owned(), style));
        }

        Paragraph::new(Line::from(spans)).render(area, buf);
    }
}

fn visible_start(segments: &[&str], max_width: usize) -> (usize, bool) {
    let total: usize = segments
        .iter()
        .enumerate()
        .map(|(i, s)| UnicodeWidthStr::width(*s) + if i > 0 { SEPARATOR_WIDTH } else { 0 })
        .sum();
    if total <= max_width || segments.len() <= 1 {
        return (0, false);
    }

    let prefix = ELLIPSIS_WIDTH + SEPARATOR_WIDTH;
    let mut start = segments.len() - 1;
    let mut used = UnicodeWidthStr::width(segments[start]);
    while start > 0 {
        let candidate = UnicodeWidthStr::width(segments[start - 1]) + SEPARATOR_WIDTH;
        if prefix + used + candidate > max_width {
            break;
        }
        start -= 1;
        used += candidate;
    }

    (start, start > 0)
}
