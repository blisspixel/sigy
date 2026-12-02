//! Searchable actions keep the surrounding workspace visible when it fits.

use super::Explorer;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph},
};

pub(super) fn render(frame: &mut Frame<'_>, area: Rect, model: &Explorer, popup: bool) {
    let host = if popup {
        Rect::new(
            area.x + 2,
            area.y + 2,
            area.width.saturating_sub(4),
            area.height.saturating_sub(4),
        )
    } else {
        area
    };
    let bordered = popup && !model.modes().linear;
    let border = u16::from(bordered) * 2;
    let width = usize::from(host.width.saturating_sub(border));
    let budget = usize::from(host.height.saturating_sub(border)).saturating_sub(2);
    let items = model.palette_rows();
    let cursor = model.palette_cursor().min(items.len().saturating_sub(1));
    let row_height = |item: &crate::explorer::actions::PaletteItem| {
        1 + usize::from(item.command.is_some()) + usize::from(item.reason.is_some())
    };
    let mut start = cursor;
    let mut used = items.get(cursor).map_or(0, row_height);
    while start > 0 && used + row_height(&items[start - 1]) <= budget {
        start -= 1;
        used += row_height(&items[start]);
    }
    let mut lines = vec![Line::raw(super::clip(&model.palette_heading(), width))];
    if items.is_empty() {
        lines.push(Line::raw("No matching action."));
    }
    let mut used = 0;
    for (index, item) in items.iter().enumerate().skip(start) {
        if used + row_height(item) > budget {
            break;
        }
        used += row_height(item);
        let selected = cursor == index;
        let text = format!("{}{}", if selected { "> " } else { "  " }, item.label);
        let mut line = Line::raw(super::clip(&text, width));
        if selected && !model.modes().linear {
            line = line.style(Style::default().add_modifier(Modifier::REVERSED));
        }
        lines.push(line);
        for text in [item.command.as_deref(), item.reason.as_deref()]
            .into_iter()
            .flatten()
        {
            lines.push(Line::raw(super::clip(text, width)));
        }
    }
    lines.truncate(usize::from(host.height.saturating_sub(border)).saturating_sub(1));
    lines.push(Line::raw(super::clip(
        "Esc closes; Enter runs; Up/Down select; type to filter",
        width,
    )));
    frame.render_widget(Clear, host);
    let mut paragraph = Paragraph::new(lines);
    if bordered {
        paragraph = paragraph.block(Block::default().borders(Borders::ALL));
    }
    frame.render_widget(paragraph, host);
}
