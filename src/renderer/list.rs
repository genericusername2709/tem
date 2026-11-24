use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::{List, ListItem, ListState},
};

use crate::{
    filesystem::FileSystem,
    renderer::{Renderer, RendererType},
};

pub fn new() -> RendererType {
    RendererType::List
}

pub async fn init(_: &mut Renderer) {}

pub fn render(area: Rect, frame: &mut Frame<'_>, filesystem: &FileSystem) {
    if let Some((_, path)) = filesystem.get_selected_dir_file() {
        let filtered_file_list = filesystem.get_file_list_for_rendering();
        let selected_file = filesystem
            .get_file_list_for_rendering()
            .position(|(_, file_path)| path == file_path);
        let file_list: Vec<ListItem> = filtered_file_list
            .map(|(_, path)| {
                (
                    path,
                    format!("{}", path.file_name().unwrap_or_default().display()),
                )
            })
            .map(|(path, path_name)| {
                ListItem::new(path_name).style(Style::new().fg(if path.is_dir() {
                    Color::Blue
                } else {
                    Color::White
                }))
            })
            .collect();
        frame.render_stateful_widget(
            List::new(file_list).highlight_style(Modifier::REVERSED),
            area,
            &mut ListState::default().with_selected(selected_file),
        );
    }
}
