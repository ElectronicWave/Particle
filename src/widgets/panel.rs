use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    widgets::{Block, BorderType, Borders, Padding},
};

use crate::theme::Theme;

pub fn render(frame: &mut Frame, area: Rect, theme: Theme, focused: bool) -> Rect {
    let border_color = if focused {
        theme.border_focused
    } else {
        theme.border
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border_color))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);

    frame.render_widget(block, area);
    inner
}
