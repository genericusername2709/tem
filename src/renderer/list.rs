use mime_guess2::{from_ext, mime};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::{List, ListItem, ListState, Paragraph},
};

use crate::{
    filesystem::{FileInfo, FileSystem},
    renderer::RendererType,
};

pub fn new() -> RendererType {
    RendererType::List {
        list_state: ListState::default(),
    }
}

pub fn init() {}

fn compute_viewport_offset(
    current_offset: usize,
    selected: Option<usize>,
    total: usize,
    viewport_height: usize,
) -> usize {
    if total == 0 || viewport_height == 0 {
        return 0;
    }
    let mut offset = current_offset.min(total.saturating_sub(viewport_height));
    if let Some(sel) = selected {
        if sel < offset {
            offset = sel;
        } else if sel >= offset + viewport_height {
            offset = sel + 1 - viewport_height;
        }
    }
    offset
}

pub fn render(
    area: Rect,
    frame: &mut Frame<'_>,
    list_state: &mut ListState,
    filesystem: &FileSystem,
) {
    let total = filesystem.visible_file_count();
    if total == 0 {
        list_state.select(None);
        *list_state.offset_mut() = 0;
        frame.render_widget(
            Paragraph::new("No files to display").style(Style::new().fg(Color::DarkGray)),
            area,
        );
        return;
    }

    let viewport_height = area.height as usize;
    if viewport_height == 0 {
        return;
    }

    let selected_vis_idx = filesystem.selected_visible_index();
    let offset =
        compute_viewport_offset(list_state.offset(), selected_vis_idx, total, viewport_height);
    *list_state.offset_mut() = offset;
    list_state.select(selected_vis_idx);

    let file_list: Vec<ListItem> = filesystem
        .get_visible_window(offset, viewport_height)
        .map(|file_info| {
            let path_name = format!(
                "{} {}",
                get_mime_symbol(file_info),
                file_info.name_lossy()
            );
            ListItem::new(path_name).style(Style::new().fg(if file_info.is_dir {
                Color::Blue
            } else if file_info.is_symlink {
                Color::Cyan
            } else if file_info.is_executable {
                Color::Green
            } else {
                Color::White
            }))
        })
        .collect();

    let mut window_state = ListState::default()
        .with_selected(selected_vis_idx.and_then(|s| s.checked_sub(offset)));
    frame.render_stateful_widget(
        List::new(file_list).highlight_style(Modifier::REVERSED),
        area,
        &mut window_state,
    );
}

fn is_ext_in(ext: &str, candidates: &[&str]) -> bool {
    candidates
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

fn get_mime_symbol(file_info: &FileInfo) -> char {
    if file_info.is_dir {
        return '📁';
    }
    if file_info.is_symlink {
        return '🔗';
    }

    let ext = file_info.extension();
    if let Some(ext) = ext {
        if ext.eq_ignore_ascii_case("rs") {
            return '🦀';
        }
        if is_ext_in(ext, &["py", "pyw", "pyi"]) {
            return '🐍';
        }
        if is_ext_in(ext, &["sh", "bash", "zsh", "fish"]) {
            return '🐚';
        }
        if is_ext_in(ext, &["cpp", "cc", "cxx", "hpp", "hh", "hxx", "c", "h"]) {
            return '💻';
        }
    }

    if file_info.is_executable {
        return '⚡';
    }

    if let Some(ext) = ext
        && let Some(guess) = from_ext(ext).first()
    {
        return match (guess.type_(), guess.subtype()) {
            (mime::IMAGE, _) => '🌄',
            (mime::VIDEO, _) => '🎬',
            (mime::AUDIO, _) => '🎵',
            (mime::TEXT, _) => '📝',
            (mime::APPLICATION, s) if s == "pdf" => '📕',
            (mime::APPLICATION, s)
                if matches!(
                    s.as_str(),
                    "zip" | "x-tar" | "gzip" | "x-bzip2" | "x-xz" | "x-7z-compressed"
                ) =>
            {
                '📦'
            }
            (mime::APPLICATION, s)
                if matches!(s.as_str(), "json" | "javascript" | "xml" | "toml") =>
            {
                '🧾'
            }
            _ => '📄',
        };
    }

    '📄'
}

#[cfg(test)]
mod tests {
    use super::compute_viewport_offset;

    #[test]
    fn compute_viewport_offset_handles_scrolling_clamping_and_empty() {
        // Empty or zero height
        assert_eq!(compute_viewport_offset(5, None, 0, 10), 0);
        assert_eq!(compute_viewport_offset(5, Some(2), 10, 0), 0);

        // Selection inside current window keeps offset
        assert_eq!(compute_viewport_offset(2, Some(4), 20, 5), 2);

        // Scroll down when selection moves past bottom of viewport
        assert_eq!(compute_viewport_offset(2, Some(7), 20, 5), 3);

        // Scroll up / wrap to top when selection moves above offset
        assert_eq!(compute_viewport_offset(5, Some(1), 20, 5), 1);
        assert_eq!(compute_viewport_offset(10, Some(0), 20, 5), 0);

        // Offset clamps when list shrinks
        assert_eq!(compute_viewport_offset(15, Some(3), 6, 5), 1);
        assert_eq!(compute_viewport_offset(15, Some(1), 3, 5), 0);
    }

    #[test]
    fn get_mime_symbol_marks_non_dir_symlinks_with_link_icon() {
        use std::ffi::OsString;

        let file_symlink = super::FileInfo {
            name: OsString::from("link.rs"),
            is_dir: false,
            is_symlink: true,
            is_hidden: false,
            is_executable: false,
            size: None,
            modified: None,
            accessed: None,
        };
        assert_eq!(super::get_mime_symbol(&file_symlink), '🔗');

        let dir_symlink = super::FileInfo {
            name: OsString::from("dir_link"),
            is_dir: true,
            is_symlink: true,
            is_hidden: false,
            is_executable: false,
            size: None,
            modified: None,
            accessed: None,
        };
        assert_eq!(super::get_mime_symbol(&dir_symlink), '📁');
    }

    #[test]
    fn get_mime_symbol_matches_extensions_case_insensitively() {
        use std::ffi::OsString;

        let make = |name: &str| super::FileInfo {
            name: OsString::from(name),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_executable: false,
            size: None,
            modified: None,
            accessed: None,
        };

        assert_eq!(super::get_mime_symbol(&make("MAIN.RS")), '🦀');
        assert_eq!(super::get_mime_symbol(&make("script.PY")), '🐍');
        assert_eq!(super::get_mime_symbol(&make("run.ZSH")), '🐚');
        assert_eq!(super::get_mime_symbol(&make("lib.HPP")), '💻');
        assert_eq!(super::get_mime_symbol(&make("photo.PNG")), '🌄');
    }

    #[test]
    fn render_handles_empty_viewport_windowing_and_zero_height() {
        use clap::Parser;
        use ratatui::{Terminal, backend::TestBackend};
        use std::ffi::OsString;
        use crate::cli::Cli;

        let buffer_text = |term: &Terminal<TestBackend>| -> String {
            let buf = term.backend().buffer();
            (0..buf.area.height)
                .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };

        let dir = std::env::temp_dir().join(format!("tem_list_render_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        let cli = Cli::parse_from(["tem", "--path", canonical.to_str().unwrap()]);
        let mut fs = super::FileSystem::new(&cli);
        let mut list_state = super::ListState::default();

        // Empty directory renders placeholder and resets list_state
        let mut term = Terminal::new(TestBackend::new(30, 3)).unwrap();
        term.draw(|frame| super::render(frame.area(), frame, &mut list_state, &fs))
            .unwrap();
        assert_eq!(list_state.selected(), None);
        assert!(buffer_text(&term).contains("No files to display"));

        // Populate 10 files -> 3-row viewport renders only visible window and scrolls
        let batch: Vec<_> = (0..10)
            .map(|i| super::FileInfo {
                name: OsString::from(format!("file_{i:02}.txt")),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: false,
                size: None,
                modified: None,
                accessed: None,
            })
            .collect();
        fs.handle_batch_load(canonical.clone(), batch);

        term.draw(|frame| super::render(frame.area(), frame, &mut list_state, &fs))
            .unwrap();
        let top_text = buffer_text(&term);
        assert!(top_text.contains("file_00.txt"));
        assert!(top_text.contains("file_02.txt"));
        assert!(!top_text.contains("file_03.txt"));

        // Move selection to file_04 -> viewport scrolls down to [2..=4]
        for _ in 0..4 {
            assert!(fs.select_next());
        }
        term.draw(|frame| super::render(frame.area(), frame, &mut list_state, &fs))
            .unwrap();
        let scrolled_text = buffer_text(&term);
        assert!(!scrolled_text.contains("file_01.txt"));
        assert!(scrolled_text.contains("file_04.txt"));

        // Zero-height area returns cleanly without panicking
        let mut zero_term = Terminal::new(TestBackend::new(20, 0)).unwrap();
        zero_term
            .draw(|frame| super::render(frame.area(), frame, &mut list_state, &fs))
            .unwrap();

        let _ = std::fs::remove_dir_all(&canonical);
    }
}
