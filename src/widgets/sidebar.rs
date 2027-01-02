use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    widgets::{
        Block, BorderType, Borders, HighlightSpacing, List, ListState, Padding, StatefulWidget,
        Widget,
    },
};

use crate::{t, theme::Theme};

pub struct Sidebar {
    items: Vec<String>,
    selected: usize,
    focused: bool,
    theme: Theme,
}

impl Sidebar {
    pub fn new(items: Vec<String>, selected: usize, focused: bool, theme: Theme) -> Self {
        Self {
            items,
            selected,
            focused,
            theme,
        }
    }

    pub fn scroll_offset(selected: usize, visible_rows: u16) -> usize {
        let rows = usize::from(visible_rows);
        if rows == 0 {
            return 0;
        }
        selected.saturating_add(1).saturating_sub(rows)
    }
}

impl Widget for Sidebar {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let border_style = if self.focused {
            Style::new().fg(self.theme.border_focused)
        } else {
            Style::new().fg(self.theme.border)
        };
        let title_style = if self.focused {
            Style::new()
                .fg(self.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(self.theme.text_muted)
        };
        let highlight_style = if self.focused {
            self.theme.selection_style()
        } else {
            Style::new().fg(self.theme.accent)
        };

        let block = Block::default()
            .title(format!(" {} ", t!("app.name")))
            .title_style(title_style)
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border_style)
            .padding(Padding::horizontal(1));
        let inner = block.inner(area);
        let offset = Self::scroll_offset(self.selected, inner.height);

        let list = List::new(self.items)
            .block(block)
            .style(Style::new().fg(self.theme.text_muted))
            .highlight_style(highlight_style)
            .highlight_symbol("▌ ")
            .highlight_spacing(HighlightSpacing::Always);

        let mut state = ListState::default()
            .with_selected(Some(self.selected))
            .with_offset(offset);
        StatefulWidget::render(list, area, buf, &mut state);
    }
}
