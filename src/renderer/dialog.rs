use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::{Block, Clear, List, ListItem, ListState, Paragraph},
};
use unicode_width::UnicodeWidthStr;

#[derive(Debug, PartialEq, Eq)]
pub struct DialogList<'a> {
    pub title: &'a str,
    pub items: &'a [String],
    pub selected: usize,
    pub footer: &'a str,
}

pub fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

pub fn render(
    area: Rect,
    frame: &mut Frame<'_>,
    dialog: &DialogList<'_>,
    list_state: &mut ListState,
) {
    if area.width < 4 || area.height < 3 {
        return;
    }

    let max_item_len = dialog
        .items
        .iter()
        .map(|s| UnicodeWidthStr::width(s.as_str()))
        .max()
        .unwrap_or(0);
    let content_width = max_item_len
        .max(UnicodeWidthStr::width(dialog.title))
        .max(UnicodeWidthStr::width(dialog.footer))
        .saturating_add(6)
        .min(u16::MAX as usize) as u16;
    let width = content_width
        .clamp(area.width.min(32), area.width.min(64))
        .min(area.width);
    let desired_height = dialog
        .items
        .len()
        .max(1)
        .saturating_add(2)
        .min(u16::MAX as usize) as u16;
    let height = desired_height
        .clamp(area.height.min(5), area.height.min(16))
        .min(area.height);

    let popup = centered_rect(area, width, height);
    frame.render_widget(Clear, popup);

    let block = Block::bordered()
        .title(format!(" {} ", dialog.title))
        .title_bottom(format!(" {} ", dialog.footer))
        .border_style(Style::new().fg(Color::Cyan));

    if dialog.items.is_empty() {
        list_state.select(None);
        frame.render_widget(
            Paragraph::new("No applications available")
                .style(Style::new().fg(Color::DarkGray))
                .block(block),
            popup,
        );
        return;
    }

    let selected = dialog.selected.min(dialog.items.len() - 1);
    list_state.select(Some(selected));

    let items: Vec<ListItem> = dialog
        .items
        .iter()
        .map(|label| ListItem::new(label.as_str()))
        .collect();
    frame.render_stateful_widget(
        List::new(items)
            .block(block)
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .highlight_symbol("▶ "),
        popup,
        list_state,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn centered_rect_centers_and_clamps_to_area() {
        let area = Rect::new(10, 5, 80, 24);
        assert_eq!(centered_rect(area, 40, 10), Rect::new(30, 12, 40, 10));

        // Oversized dimensions clamp cleanly to the bounding area
        assert_eq!(centered_rect(area, 120, 50), area);

        // Non-zero origin with small area
        let small = Rect::new(4, 2, 10, 6);
        assert_eq!(centered_rect(small, 6, 4), Rect::new(6, 3, 6, 4));
    }

    #[test]
    fn render_displays_items_empty_state_and_handles_tiny_areas() {
        let mut terminal = Terminal::new(TestBackend::new(60, 14)).unwrap();
        let mut list_state = ListState::default();
        let items = vec!["Neovim".to_string(), "VS Code".to_string()];

        // Non-empty dialog renders title, items, footer, and clamps out-of-bounds selection
        terminal
            .draw(|frame| {
                let dlg = DialogList {
                    title: "Open With",
                    items: &items,
                    selected: 99,
                    footer: "Enter Open",
                };
                render(frame.area(), frame, &dlg, &mut list_state);
            })
            .unwrap();
        assert_eq!(list_state.selected(), Some(1));
        let rendered = buffer_text(&terminal);
        assert!(rendered.contains("Open With"));
        assert!(rendered.contains("Neovim"));
        assert!(rendered.contains("▶ VS Code"));
        assert!(rendered.contains("Enter Open"));

        // Empty dialog renders fallback text and clears selection
        terminal
            .draw(|frame| {
                let dlg = DialogList {
                    title: "Empty",
                    items: &[],
                    selected: 0,
                    footer: "Esc",
                };
                render(frame.area(), frame, &dlg, &mut list_state);
            })
            .unwrap();
        assert_eq!(list_state.selected(), None);
        assert!(buffer_text(&terminal).contains("No applications available"));

        // Tiny area returns cleanly without panicking
        let mut tiny = Terminal::new(TestBackend::new(3, 2)).unwrap();
        tiny.draw(|frame| {
            let dlg = DialogList {
                title: "T",
                items: &items,
                selected: 0,
                footer: "F",
            };
            render(frame.area(), frame, &dlg, &mut list_state);
        })
        .unwrap();
    }
}
