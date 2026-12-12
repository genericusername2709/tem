use std::time::{SystemTime, UNIX_EPOCH};

use log::error;
use ratatui::{
    DefaultTerminal, Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Style},
    widgets::{ListState, Paragraph},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{
    cli::Cli,
    filesystem::{FileInfo, FileSystem},
};

mod dialog;
mod list;

pub use dialog::DialogList;

pub struct Renderer {
    terminal: Option<DefaultTerminal>,
    view: RendererView,
}

#[derive(Debug, PartialEq, Eq)]
pub enum InputBarState<'a> {
    None,
    Search,
    Rename { buffer: &'a str, cursor: usize },
    CreateFile { buffer: &'a str, cursor: usize },
}

#[derive(Debug, PartialEq, Eq)]
pub struct RenderContext<'a> {
    pub input_bar: InputBarState<'a>,
    pub dialog: Option<DialogList<'a>>,
    pub status_message: Option<&'a str>,
}

struct RendererView {
    renderer_type: RendererType,
    dialog_list_state: ListState,
}

pub enum RendererType {
    List { list_state: ListState },
}

impl Renderer {
    pub fn new(_: &Cli) -> Renderer {
        Renderer {
            terminal: None,
            view: RendererView {
                renderer_type: list::new(),
                dialog_list_state: ListState::default(),
            },
        }
    }

    pub fn init(&mut self) {
        self.terminal = Some(ratatui::init());
        self.init_panic_hook();
        self.clear();

        match self.view.renderer_type {
            RendererType::List { list_state: _ } => {
                list::init();
            }
        }
    }

    pub fn render(&mut self, filesystem: &FileSystem, ctx: &RenderContext<'_>) {
        if let Some(terminal) = &mut self.terminal {
            let view = &mut self.view;
            let _ = terminal
                .draw(|frame| view.render_frame(frame, filesystem, ctx))
                .inspect_err(|e| error!("Error occurred while trying to draw to terminal: {}", e));
        }
    }

    pub fn clear(&mut self) {
        if let Some(terminal) = &mut self.terminal {
            let _ = terminal
                .clear()
                .inspect_err(|e| error!("Failed to clear terminal: {}", e));
        }
    }

    fn init_panic_hook(&self) {
        let original_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            ratatui::restore();
            original_hook(panic_info);
        }));
    }
}

impl RendererView {
    fn render_frame(
        &mut self,
        frame: &mut Frame,
        filesystem: &FileSystem,
        ctx: &RenderContext<'_>,
    ) {
        let layout = Layout::vertical([
            Constraint::Length(1), // Header for rendering the current_dir path
            Constraint::Fill(1),   // Main area to render list of files and folders
            Constraint::Length(1), // Area to render search query, input bar, or status message
        ]);
        let [pwd_header_area, file_list_area, bottom_bar_area] = frame.area().layout(&layout);

        self.render_pwd(pwd_header_area, frame, filesystem);
        self.render_file_system(file_list_area, frame, filesystem);
        self.render_bottom_bar(bottom_bar_area, frame, filesystem, ctx);

        if let Some(dialog) = &ctx.dialog {
            dialog::render(frame.area(), frame, dialog, &mut self.dialog_list_state);
        } else {
            self.dialog_list_state.select(None);
            *self.dialog_list_state.offset_mut() = 0;
        }
    }

    fn render_pwd(&self, area: Rect, frame: &mut Frame, filesystem: &FileSystem) {
        let current_dir = format!(
            "{}  [Sort: {}]",
            filesystem.get_current_dir().display(),
            filesystem.sort_mode()
        );
        frame.render_widget(current_dir, area);
    }

    fn render_file_system(&mut self, area: Rect, frame: &mut Frame, filesystem: &FileSystem) {
        match &mut self.renderer_type {
            RendererType::List { list_state } => list::render(area, frame, list_state, filesystem),
        }
    }

    fn slice_tail_to_width(s: &str, max_width: usize) -> &str {
        if max_width == 0 {
            return "";
        }
        let total_width = UnicodeWidthStr::width(s);
        if total_width <= max_width {
            return s;
        }
        let need_to_drop = total_width - max_width;
        let mut dropped = 0;
        for (idx, ch) in s.char_indices() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if dropped >= need_to_drop && w > 0 {
                return &s[idx..];
            }
            dropped += w;
        }
        ""
    }

    fn slice_head_to_width(s: &str, max_width: usize) -> &str {
        let mut width = 0;
        let mut end = 0;
        for (idx, ch) in s.char_indices() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if width + w > max_width {
                break;
            }
            width += w;
            end = idx + ch.len_utf8();
        }
        &s[..end]
    }

    fn window_around_cursor(
        text: &str,
        cursor: usize,
        total_width: usize,
    ) -> (&str, &str, usize) {
        let cursor = cursor.min(text.len());
        let cursor = if text.is_char_boundary(cursor) {
            cursor
        } else {
            text.char_indices()
                .take_while(|(i, _)| *i < cursor)
                .last()
                .map_or(0, |(i, _)| i)
        };
        let avail_before = total_width.saturating_sub(1);
        let visible_before = Self::slice_tail_to_width(&text[..cursor], avail_before);
        let before_width = UnicodeWidthStr::width(visible_before);
        let remaining = total_width.saturating_sub(before_width);
        let visible_after = Self::slice_head_to_width(&text[cursor..], remaining);
        (visible_before, visible_after, before_width)
    }

    fn render_input_line(
        area: Rect,
        frame: &mut Frame,
        prefix: &str,
        text: &str,
        cursor: usize,
        style: Style,
    ) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let max_cursor_col = (area.width as usize).saturating_sub(1);
        let prefix_width = UnicodeWidthStr::width(prefix);

        let (display, cursor_offset) = if prefix_width <= max_cursor_col {
            let text_area_width = (area.width as usize).saturating_sub(prefix_width);
            let (vis_before, vis_after, cursor_in_text) =
                Self::window_around_cursor(text, cursor, text_area_width);
            let offset = (prefix_width + cursor_in_text).min(max_cursor_col) as u16;
            (format!("{prefix}{vis_before}{vis_after}"), offset)
        } else {
            let combined = format!("{prefix}{text}");
            let combined_cursor = prefix.len().saturating_add(cursor.min(text.len()));
            let (vis_before, vis_after, cursor_col) =
                Self::window_around_cursor(&combined, combined_cursor, area.width as usize);
            let offset = cursor_col.min(max_cursor_col) as u16;
            (format!("{vis_before}{vis_after}"), offset)
        };

        frame.render_widget(Paragraph::new(display).style(style), area);
        frame.set_cursor_position((area.x + cursor_offset, area.y));
    }

    fn render_bottom_bar(
        &self,
        area: Rect,
        frame: &mut Frame,
        filesystem: &FileSystem,
        ctx: &RenderContext<'_>,
    ) {
        let query = filesystem.get_current_search_string();
        match ctx.input_bar {
            InputBarState::Search => {
                Self::render_input_line(
                    area,
                    frame,
                    "/",
                    query,
                    query.len(),
                    Style::new().fg(Color::Yellow),
                );
            }
            InputBarState::Rename { buffer, cursor } => {
                Self::render_input_line(
                    area,
                    frame,
                    "Rename: ",
                    buffer,
                    cursor,
                    Style::new().fg(Color::Cyan),
                );
            }
            InputBarState::CreateFile { buffer, cursor } => {
                Self::render_input_line(
                    area,
                    frame,
                    "Create: ",
                    buffer,
                    cursor,
                    Style::new().fg(Color::Green),
                );
            }
            InputBarState::None => {
                if let Some(msg) = ctx.status_message {
                    frame.render_widget(
                        Paragraph::new(msg).style(Style::new().fg(Color::Red)),
                        area,
                    );
                } else if !query.is_empty() {
                    frame.render_widget(
                        Paragraph::new(format!("/{query} (Esc to clear)"))
                            .style(Style::new().fg(Color::DarkGray)),
                        area,
                    );
                } else if let Some(file_info) = filesystem.get_selected_file() {
                    frame.render_widget(
                        Paragraph::new(format_file_metadata(file_info))
                            .style(Style::new().fg(Color::DarkGray)),
                        area,
                    );
                }
            }
        }
    }
}

fn format_size(size: Option<u64>) -> String {
    let Some(bytes) = size else {
        return "N/A".to_string();
    };
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = bytes as f64;
    let mut unit = "B";
    for u in UNITS {
        value /= 1024.0;
        unit = u;
        if value < 1024.0 {
            break;
        }
    }
    format!("{value:.1} {unit}")
}

fn format_file_metadata(file_info: &FileInfo) -> String {
    if file_info.is_dir {
        format!(
            "Dir | Modified: {} | Opened: {}",
            format_system_time(file_info.modified),
            format_system_time(file_info.accessed),
        )
    } else {
        format!(
            "Size: {} | Modified: {} | Opened: {}",
            format_size(file_info.size),
            format_system_time(file_info.modified),
            format_system_time(file_info.accessed),
        )
    }
}

#[cfg(unix)]
fn format_system_time(time: Option<SystemTime>) -> String {
    let Some(time) = time else {
        return "N/A".to_string();
    };
    let timestamp = match time.duration_since(UNIX_EPOCH) {
        Ok(dur) => libc::time_t::try_from(dur.as_secs()).ok(),
        Err(err) => libc::time_t::try_from(err.duration().as_secs())
            .ok()
            .and_then(|secs| secs.checked_neg()),
    };
    let Some(t) = timestamp else {
        return "N/A".to_string();
    };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let res = unsafe { libc::localtime_r(&t, &mut tm) };
    if res.is_null() {
        return "N/A".to_string();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
    )
}

#[cfg(not(unix))]
fn format_system_time(time: Option<SystemTime>) -> String {
    let Some(time) = time else {
        return "N/A".to_string();
    };
    let Ok(dur) = time.duration_since(UNIX_EPOCH) else {
        return "N/A".to_string();
    };
    let total_secs = dur.as_secs();
    let days = (total_secs / 86_400) as i64;
    let rem = total_secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    // Howard Hinnant's civil-from-days algorithm (UTC)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02} UTC")
}

impl Drop for Renderer {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::time::Duration;

    #[test]
    fn format_system_time_handles_none_and_epoch_offset() {
        assert_eq!(format_system_time(None), "N/A");

        let formatted = format_system_time(Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)));
        assert_ne!(formatted, "N/A");
        assert!(formatted.len() >= 19);
        assert_eq!(&formatted[4..5], "-");
        assert_eq!(&formatted[7..8], "-");
        assert_eq!(&formatted[10..11], " ");
        assert_eq!(&formatted[13..14], ":");
        assert_eq!(&formatted[16..17], ":");
    }

    #[test]
    fn format_size_formats_bytes_and_units() {
        assert_eq!(format_size(None), "N/A");
        assert_eq!(format_size(Some(0)), "0 B");
        assert_eq!(format_size(Some(512)), "512 B");
        assert_eq!(format_size(Some(1024)), "1.0 KiB");
        assert_eq!(format_size(Some(1536)), "1.5 KiB");
        assert_eq!(format_size(Some(1024 * 1024)), "1.0 MiB");
        assert_eq!(format_size(Some(1024 * 1024 * 1024)), "1.0 GiB");
    }

    #[test]
    fn format_file_metadata_includes_size_and_timestamps() {
        let ts = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let file = FileInfo {
            name: OsString::from("sample.txt"),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_executable: false,
            size: Some(1536),
            modified: Some(ts),
            accessed: None,
        };
        let rendered = format_file_metadata(&file);
        assert!(rendered.starts_with("Size: 1.5 KiB | Modified: "));
        assert!(rendered.ends_with(" | Opened: N/A"));

        let dir = FileInfo {
            name: OsString::from("dir"),
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_executable: false,
            size: Some(4096),
            modified: Some(ts),
            accessed: None,
        };
        let dir_rendered = format_file_metadata(&dir);
        assert!(dir_rendered.starts_with("Dir | Modified: "));
        assert!(dir_rendered.ends_with(" | Opened: N/A"));
    }

    #[test]
    fn render_input_line_aligns_wide_chars_and_scrolls_horizontally() {
        use ratatui::{Terminal, backend::TestBackend, layout::Position};

        let backend = TestBackend::new(12, 1);
        let mut terminal = Terminal::new(backend).unwrap();

        // Wide characters: "/" (1) + "你好" (4) = 5 -> cursor at x = 5
        terminal
            .draw(|frame| {
                RendererView::render_input_line(
                    frame.area(),
                    frame,
                    "/",
                    "你好",
                    "你好".len(),
                    Style::default(),
                );
            })
            .unwrap();
        assert_eq!(
            terminal.get_cursor_position().unwrap(),
            Position::new(5, 0)
        );

        // Mid-string cursor on wide characters: "/" (1) + "你" (2) = 3 -> cursor at x = 3
        terminal
            .draw(|frame| {
                RendererView::render_input_line(
                    frame.area(),
                    frame,
                    "/",
                    "你好",
                    "你".len(),
                    Style::default(),
                );
            })
            .unwrap();
        assert_eq!(
            terminal.get_cursor_position().unwrap(),
            Position::new(3, 0)
        );

        // Long input scrolls horizontally so tail + cursor fit within width 12
        // prefix "Rename: " (8) -> avail = 12 - 1 - 8 = 3 cols -> tail "xyz"
        let mut rendered_row = String::new();
        terminal
            .draw(|frame| {
                RendererView::render_input_line(
                    frame.area(),
                    frame,
                    "Rename: ",
                    "abcdefxyz",
                    "abcdefxyz".len(),
                    Style::default(),
                );
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        for x in 0..12 {
            rendered_row.push_str(buf[(x, 0)].symbol());
        }
        assert_eq!(rendered_row, "Rename: xyz ");
        assert_eq!(
            terminal.get_cursor_position().unwrap(),
            Position::new(11, 0)
        );

        // Mid-string cursor on long input scrolls window around cursor and renders trailing char under cursor
        let mut mid_row = String::new();
        terminal
            .draw(|frame| {
                RendererView::render_input_line(
                    frame.area(),
                    frame,
                    "Rename: ",
                    "abcdefxyz",
                    4,
                    Style::default(),
                );
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        for x in 0..12 {
            mid_row.push_str(buf[(x, 0)].symbol());
        }
        assert_eq!(mid_row, "Rename: bcde");
        assert_eq!(
            terminal.get_cursor_position().unwrap(),
            Position::new(11, 0)
        );
    }

    #[test]
    fn render_frame_resets_dialog_list_state_when_no_dialog() {
        use clap::Parser;
        use ratatui::{Terminal, backend::TestBackend};

        let cli = Cli::parse_from(["tem"]);
        let fs = FileSystem::new(&cli);
        let mut view = RendererView {
            renderer_type: list::new(),
            dialog_list_state: ListState::default(),
        };
        view.dialog_list_state.select(Some(3));
        *view.dialog_list_state.offset_mut() = 2;

        let backend = TestBackend::new(40, 10);
        let mut terminal = Terminal::new(backend).unwrap();
        let ctx = RenderContext {
            input_bar: InputBarState::None,
            dialog: None,
            status_message: None,
        };
        terminal
            .draw(|frame| view.render_frame(frame, &fs, &ctx))
            .unwrap();

        assert_eq!(view.dialog_list_state.selected(), None);
        assert_eq!(view.dialog_list_state.offset(), 0);
    }

    #[test]
    fn render_pwd_displays_sort_mode_indicator() {
        use clap::Parser;
        use ratatui::{Terminal, backend::TestBackend};

        let cli = Cli::parse_from(["tem"]);
        let mut fs = FileSystem::new(&cli);
        let view = RendererView {
            renderer_type: list::new(),
            dialog_list_state: ListState::default(),
        };

        let backend = TestBackend::new(120, 1);
        let mut terminal = Terminal::new(backend).unwrap();

        let read_row = |terminal: &Terminal<TestBackend>| -> String {
            let buf = terminal.backend().buffer();
            (0..120)
                .map(|x| buf[(x, 0)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        };

        terminal
            .draw(|frame| view.render_pwd(frame.area(), frame, &fs))
            .unwrap();
        assert!(read_row(&terminal).ends_with("  [Sort: Name]"));

        fs.cycle_sort_mode();
        terminal
            .draw(|frame| view.render_pwd(frame.area(), frame, &fs))
            .unwrap();
        assert!(read_row(&terminal).ends_with("  [Sort: Size]"));

        fs.cycle_sort_mode();
        terminal
            .draw(|frame| view.render_pwd(frame.area(), frame, &fs))
            .unwrap();
        assert!(read_row(&terminal).ends_with("  [Sort: Modified]"));
    }
}
