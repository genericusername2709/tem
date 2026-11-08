use log::error;
use ratatui::{
    DefaultTerminal, Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    widgets::{List, ListItem, ListState},
};

use crate::{
    cli::Cli,
    filesystem::{self, FileSystem},
};

mod list;

pub struct Renderer {
    terminal: Option<DefaultTerminal>,
    renderer_type: RendererType,
}

pub enum RendererType {
    List,
    // TODO: Add support for a psuedo-gui layout? - maybe.
}

impl Renderer {
    pub fn new(_: &Cli) -> Renderer {
        Renderer {
            terminal: None,
            renderer_type: list::new(),
        }
    }

    pub async fn init(&mut self) {
        self.terminal = Some(ratatui::init());
        self.init_panic_hook();
        self.clear();

        match self.renderer_type {
            RendererType::List => {
                list::init(self).await;
            }
        }
    }

    pub fn render(&mut self, filesystem: &FileSystem) {
        if let Some(mut terminal) = self.terminal.take() {
            let _ = terminal
                .draw(|frame| self.render_frame(frame, filesystem))
                .inspect_err(|e| error!("Error occured while trying to draw to terminal: {}", e));
            self.terminal = Some(terminal);
        }
    }

    fn render_frame(&mut self, frame: &mut Frame, filesystem: &FileSystem) {
        let layout = Layout::vertical([
            Constraint::Length(1), // Header for rendering the current_dir path
            Constraint::Fill(1),   // Main area to render list of files and folders
            Constraint::Length(1), // Area to render search query if not empty
        ]);
        let [pwd_header_area, file_list_area, search_query_area] = frame.area().layout(&layout);

        self.render_pwd(pwd_header_area, frame, filesystem);
        self.render_file_list(file_list_area, frame, filesystem);
        self.render_search_query(search_query_area, frame, filesystem);
    }

    fn render_pwd(&self, area: Rect, frame: &mut Frame, filesystem: &FileSystem) {
        let current_dir = format!("{}", filesystem.get_current_dir().display());
        frame.render_widget(current_dir, area);
    }

    fn render_file_list(&self, area: Rect, frame: &mut Frame, filesystem: &FileSystem) {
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

    fn render_search_query(&self, area: Rect, frame: &mut Frame, filesystem: &FileSystem) {
        // TODO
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

impl Drop for Renderer {
    fn drop(&mut self) {
        ratatui::restore();
    }
}
