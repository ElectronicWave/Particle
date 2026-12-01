use ratail::HitMap;
use ratatui::{
    layout::Rect,
    style::Style,
    text::Span,
};
use unicode_width::UnicodeWidthStr;

use crate::theme::Theme;

const LEFT_ARROW: &str = "‹ ";
const RIGHT_ARROW: &str = " ›";
const ARROW_WIDTH: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepPart {
    Decrement,
    Value,
    Increment,
}

/// An inline `‹ value ›` stepper control with clickable decrement, value, and
/// increment hit regions.
pub struct Stepper<'a> {
    value: &'a str,
    theme: Theme,
}

impl<'a> Stepper<'a> {
    pub fn new(value: &'a str, theme: Theme) -> Self {
        Self { value, theme }
    }

    pub fn spans(&self) -> Vec<Span<'static>> {
        let arrow = Style::new().fg(self.theme.accent);
        vec![
            Span::styled(LEFT_ARROW, arrow),
            Span::raw(self.value.to_owned()),
            Span::styled(RIGHT_ARROW, arrow),
        ]
    }

    pub fn register_hits<T>(
        &self,
        origin_x: u16,
        row: u16,
        max_right: u16,
        hits: &mut HitMap<T>,
        mut make_id: impl FnMut(StepPart) -> T,
    ) {
        if origin_x >= max_right {
            return;
        }

        let mut x = origin_x;
        let dec_w = ARROW_WIDTH.min(max_right.saturating_sub(x));
        if dec_w > 0 {
            hits.register(Rect::new(x, row, dec_w, 1), make_id(StepPart::Decrement));
            x = x.saturating_add(dec_w);
        }

        let val_w = (UnicodeWidthStr::width(self.value) as u16).min(max_right.saturating_sub(x));
        if val_w > 0 {
            hits.register(Rect::new(x, row, val_w, 1), make_id(StepPart::Value));
            x = x.saturating_add(val_w);
        }

        let inc_w = ARROW_WIDTH.min(max_right.saturating_sub(x));
        if inc_w > 0 {
            hits.register(Rect::new(x, row, inc_w, 1), make_id(StepPart::Increment));
        }
    }
}
