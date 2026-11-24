use std::path::PathBuf;

use futures::StreamExt;
use log::error;
use tokio::sync::{mpsc, mpsc::Sender};

use crossterm::event::{Event, EventStream, KeyCode};

use crate::cli::Cli;
use crate::filesystem::{FileInfo, FileSystem, FileSystemEvent};
use crate::renderer::Renderer;

#[derive(Debug)]
pub enum AppEvent {
    FilesystemUpdate {
        filesystem_event: notify::Event,
    },
    FilesystemLoad {
        file_info: FileInfo,
    },
    FilesystemRename {
        original_path: PathBuf,
        new_file_info: FileInfo,
    },
    FilesystemDelete {
        deleted_path: PathBuf,
    },
    DirUpdate,
}

pub struct App {
    app_state: AppState,
    file_system: FileSystem,
    renderer: Renderer,
}

#[derive(PartialEq)]
enum AppState {
    Normal,
    AcceptInput,
    Quit,
}

impl App {
    const MPSC_BUFFER_SIZE: usize = 32;

    pub fn new(cli: Cli) -> Self {
        Self {
            file_system: FileSystem::new(&cli),
            app_state: AppState::Normal,
            renderer: Renderer::new(&cli),
        }
    }

    pub async fn run(&mut self) {
        let (app_event_sender, mut app_event_receiver) =
            mpsc::channel::<AppEvent>(Self::MPSC_BUFFER_SIZE);
        self.init(app_event_sender.clone()).await;
        let mut events = EventStream::new();
        let mut should_render = true;

        while self.app_state != AppState::Quit {
            if should_render {
                self.renderer.render(&self.file_system);
                should_render = false;
            }

            tokio::select! {
                maybe_event = events.next() => {
                    match maybe_event {
                        Some(Ok(event)) => {
                            should_render = self.handle_input_event(&event, app_event_sender.clone()).await;}
                        Some(Err(e)) => {
                            error!("Error occured while trying to handle crossterm input, {}", e);
                        }
                        None => break,
                    }
                }

                maybe_app_event = app_event_receiver.recv() => {
                    match maybe_app_event {
                        Some(app_event) => {
                            should_render = self.handle_app_event(&app_event, app_event_sender.clone()).await;
                        }
                        None => break,
                    }
                }
            };
        }
    }

    async fn init(&mut self, app_event_sender: Sender<AppEvent>) {
        self.renderer.init().await;
        self.file_system
            .load_file_explorer(app_event_sender.clone());
    }

    async fn handle_input_event(
        &mut self,
        event: &Event,
        app_event_sender: Sender<AppEvent>,
    ) -> bool {
        if let Event::Key(key_event) = event {
            let keycode = key_event.code;
            let _modifiers = key_event.modifiers;

            if self.app_state == AppState::AcceptInput {
                todo!()
            } else {
                return self
                    .handle_key_event_normal_mode(keycode, app_event_sender)
                    .await;
            }
        } else if let Event::Mouse(_mouse_event) = event {
            // TODO: Handle mouse events
        } else if event == &Event::FocusLost {
            // TODO: Focus left pass this to plugins
        } else if event == &Event::FocusGained {
            // TODO: Focus gained pass this to plugins
        } else if let Event::Resize(_width, _height) = event {
            return true;
        }

        false
    }

    async fn handle_key_event_normal_mode(
        &mut self,
        keycode: KeyCode,
        app_event_sender: Sender<AppEvent>,
    ) -> bool {
        match keycode {
            KeyCode::Char('q') => {
                self.app_state = AppState::Quit;
                return false;
            }

            KeyCode::Up => {
                self.file_system
                    .handle_file_system_event(&FileSystemEvent::PrevItem, app_event_sender)
                    .await;
                return true;
            }

            KeyCode::Down => {
                self.file_system
                    .handle_file_system_event(&FileSystemEvent::NextItem, app_event_sender)
                    .await;
                return true;
            }

            KeyCode::Right => {
                self.file_system
                    .handle_file_system_event(&FileSystemEvent::OpenFile, app_event_sender)
                    .await;
                return true;
            }

            KeyCode::Left => {
                self.file_system
                    .handle_file_system_event(&FileSystemEvent::MoveOutOfDir, app_event_sender)
                    .await;
            }

            KeyCode::Char('h') => {
                self.file_system
                    .handle_file_system_event(
                        &FileSystemEvent::ToggleShowHiddenFiles,
                        app_event_sender,
                    )
                    .await;
                return true;
            }

            // TODO: Try and match key presses inside plugins
            _ => {}
        }
        false
    }

    async fn handle_app_event(
        &mut self,
        app_event: &AppEvent,
        app_event_sender: Sender<AppEvent>,
    ) -> bool {
        match app_event {
            AppEvent::FilesystemUpdate { filesystem_event } => {
                self.file_system
                    .handle_file_system_event(
                        &FileSystemEvent::HandleFileUpdate {
                            event: filesystem_event.clone(),
                        },
                        app_event_sender,
                    )
                    .await;
                return true;
            }

            AppEvent::FilesystemLoad { file_info } => {
                self.file_system
                    .handle_file_system_event(
                        &FileSystemEvent::LoadFile {
                            file_info: file_info.clone(),
                        },
                        app_event_sender,
                    )
                    .await;
                return true;
            }

            AppEvent::FilesystemRename {
                original_path,
                new_file_info,
            } => {
                self.file_system
                    .handle_file_system_event(
                        &FileSystemEvent::RenameFile {
                            current_file: original_path.clone(),
                            renamed_file: new_file_info.clone(),
                        },
                        app_event_sender,
                    )
                    .await;
                return true;
            }

            AppEvent::FilesystemDelete { deleted_path } => {
                self.file_system
                    .handle_file_system_event(
                        &FileSystemEvent::DeleteFile {
                            path: deleted_path.clone(),
                        },
                        app_event_sender,
                    )
                    .await;
                return true;
            }

            AppEvent::DirUpdate => {
                self.file_system.load_file_explorer(app_event_sender);
                return true;
            }
        }

        false
    }
}
