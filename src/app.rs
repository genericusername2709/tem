use std::path::PathBuf;

use futures_util::StreamExt;
use log::error;
use tokio::sync::{mpsc, mpsc::Sender};

use crossterm::event::EventStream;

use crate::cli::Cli;
use crate::filesystem::{FileInfo, FileSystem, OpenWithApp};
use crate::renderer::{DialogList, InputBarState, RenderContext, Renderer};
use crate::text_input::TextInput;

mod action;
mod input;

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub enum AppEvent {
    FilesystemUpdate {
        filesystem_event: notify::Event,
    },
    FilesystemBatchLoad {
        dir: PathBuf,
        files: Vec<FileInfo>,
    },
    OpenWithAppsLoaded {
        dir: PathBuf,
        target_path: PathBuf,
        result: Result<Vec<OpenWithApp>, String>,
    },
}

pub struct App {
    mode: AppMode,
    status_message: Option<String>,
    file_system: FileSystem,
    renderer: Renderer,
}

#[derive(Debug, PartialEq)]
enum AppMode {
    Normal,
    Input(AppInputComponent),
    Quit,
}

#[derive(Debug, PartialEq)]
enum AppInputComponent {
    SearchBar,
    Rename {
        original_path: PathBuf,
        input: TextInput,
    },
    CreateFile {
        input: TextInput,
    },
    OpenWithDialog {
        target_path: PathBuf,
        apps: Vec<OpenWithApp>,
        labels: Vec<String>,
        selected: usize,
    },
    ConfirmDelete {
        target_path: PathBuf,
        title: String,
        labels: Vec<String>,
        selected: usize,
    },
    HelpDialog {
        lines: Vec<String>,
        selected: usize,
    },
}

impl App {
    const MPSC_BUFFER_SIZE: usize = 256;

    pub fn new(cli: &Cli) -> Self {
        Self {
            file_system: FileSystem::new(cli),
            mode: AppMode::Normal,
            status_message: None,
            renderer: Renderer::new(cli),
        }
    }

    fn build_render_context<'a>(
        mode: &'a AppMode,
        status_message: Option<&'a str>,
    ) -> RenderContext<'a> {
        let mut input_bar = InputBarState::None;
        let mut dialog = None;

        if let AppMode::Input(input_component) = mode {
            match input_component {
                AppInputComponent::SearchBar => input_bar = InputBarState::Search,
                AppInputComponent::Rename { input, .. } => {
                    input_bar = InputBarState::Rename {
                        buffer: input.as_str(),
                        cursor: input.cursor_byte_offset(),
                    };
                }
                AppInputComponent::CreateFile { input } => {
                    input_bar = InputBarState::CreateFile {
                        buffer: input.as_str(),
                        cursor: input.cursor_byte_offset(),
                    };
                }
                AppInputComponent::OpenWithDialog {
                    labels, selected, ..
                } => {
                    dialog = Some(DialogList {
                        title: "Open With",
                        items: labels,
                        selected: *selected,
                        footer: "↑/↓ Select • Enter Open • Esc Cancel",
                    });
                }
                AppInputComponent::ConfirmDelete {
                    title,
                    labels,
                    selected,
                    ..
                } => {
                    dialog = Some(DialogList {
                        title,
                        items: labels,
                        selected: *selected,
                        footer: "↑/↓ Select • Enter Confirm • Esc Cancel",
                    });
                }
                AppInputComponent::HelpDialog { lines, selected } => {
                    dialog = Some(DialogList {
                        title: "Keybindings",
                        items: lines,
                        selected: *selected,
                        footer: "↑/↓ Scroll • Esc/? Close",
                    });
                }
            }
        }

        RenderContext {
            input_bar,
            dialog,
            status_message,
        }
    }

    pub async fn run(&mut self) {
        let (app_event_sender, mut app_event_receiver) =
            mpsc::channel::<AppEvent>(Self::MPSC_BUFFER_SIZE);
        self.init(app_event_sender.clone());
        let mut events = EventStream::new();
        let mut should_render = true;

        while self.mode != AppMode::Quit {
            if should_render {
                let ctx = Self::build_render_context(&self.mode, self.status_message.as_deref());
                self.renderer.render(&self.file_system, &ctx);
                should_render = false;
            }

            tokio::select! {
                maybe_event = events.next() => {
                    match maybe_event {
                        Some(Ok(event)) => {
                            should_render |= self.handle_input_event(&event, app_event_sender.clone()).await;
                        }
                        Some(Err(e)) => {
                            error!("Error occurred while trying to handle crossterm input, {}", e);
                        }
                        None => break,
                    }
                }

                maybe_app_event = app_event_receiver.recv() => {
                    match maybe_app_event {
                        Some(app_event) => {
                            should_render |= self.handle_app_event(app_event).await;
                            for _ in 0..256 {
                                match app_event_receiver.try_recv() {
                                    Ok(ev) => {
                                        should_render |= self.handle_app_event(ev).await;
                                    }
                                    Err(_) => break,
                                }
                            }
                        }
                        None => break,
                    }
                }
            };
        }
    }

    fn init(&mut self, app_event_sender: Sender<AppEvent>) {
        self.renderer.init();
        self.file_system.load_file_explorer(app_event_sender);
    }

    /// Central dispatch point for background events.
    /// Future plugins can intercept or override `FilesystemBatchLoad` and `FilesystemUpdate` here.
    async fn handle_app_event(&mut self, app_event: AppEvent) -> bool {
        match app_event {
            AppEvent::FilesystemUpdate { filesystem_event } => {
                self.file_system
                    .handle_watcher_event(&filesystem_event)
                    .await
            }

            AppEvent::FilesystemBatchLoad { dir, files } => {
                self.file_system.handle_batch_load(dir, files)
            }

            AppEvent::OpenWithAppsLoaded {
                dir,
                target_path,
                result,
            } => {
                if dir != *self.file_system.get_current_dir()
                    || !matches!(self.mode, AppMode::Normal)
                {
                    return false;
                }
                match result {
                    Ok(apps) => {
                        let labels = apps
                            .iter()
                            .map(|app| {
                                if app.is_default {
                                    format!("{} (default) [{}]", app.display_name, app.desktop_id)
                                } else {
                                    format!("{} [{}]", app.display_name, app.desktop_id)
                                }
                            })
                            .collect();
                        self.mode = AppMode::Input(AppInputComponent::OpenWithDialog {
                            target_path,
                            apps,
                            labels,
                            selected: 0,
                        });
                    }
                    Err(msg) => {
                        self.status_message = Some(msg);
                    }
                }
                true
            }
        }
    }
}
