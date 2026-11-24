use log::{error, warn};
use notify::event::{ModifyKind, RenameMode};
use notify::{Config, EventKind, EventKindMask, RecommendedWatcher, Watcher};
use rand::seq::IndexedRandom;
use std::path::PathBuf;
use std::{cmp, env};
use tokio::sync::mpsc::Sender;

use crate::app::AppEvent;
use crate::cli::Cli;

pub struct FileSystem {
    current_dir: PathBuf,
    current_search_string: String,
    current_dir_files: Vec<FileInfo>,
    selected_dir_file: Option<(usize, PathBuf)>,
    show_hidden: bool,
    history: Vec<PathBuf>,

    _file_watcher: Option<RecommendedWatcher>,
}

pub enum FileSystemEvent {
    LoadFile {
        file_info: FileInfo,
    },
    RenameFile {
        current_file: PathBuf,
        renamed_file: FileInfo,
    },
    DeleteFile {
        path: PathBuf,
    },

    HandleFileUpdate {
        event: notify::Event,
    },
    OpenFile,
    MoveOutOfDir,
    NextItem,
    PrevItem,
    ToggleShowHiddenFiles,
}

#[derive(Debug, Clone)]
pub struct FileInfo {
    pub path: PathBuf,
    pub is_hidden: bool,
}

#[derive(PartialEq)]
enum UpdateSelectedFileAction {
    FindNextEligible,
    Next,
    Prev,
}

impl FileSystem {
    pub fn new(cli: &Cli) -> FileSystem {
        let current_dir: PathBuf;
        if let Some(path) = cli.path.clone() {
            current_dir = PathBuf::from(path);
        } else if let Ok(dir) = env::current_dir()
            .inspect_err(|e| error!("Failed to get current working directory: {}", e))
        {
            current_dir = dir;
        } else {
            current_dir = PathBuf::new();
        }

        Self {
            current_dir: current_dir,
            current_search_string: String::new(),
            current_dir_files: vec![],
            selected_dir_file: None,
            show_hidden: false,
            history: vec![],
            _file_watcher: None,
        }
    }

    pub fn get_current_dir(&self) -> &PathBuf {
        &self.current_dir
    }

    pub fn get_selected_dir_file(&self) -> &Option<(usize, PathBuf)> {
        &self.selected_dir_file
    }

    fn is_file_visible(&self, file_info: &FileInfo) -> bool {
        // TODO: Add logic to show a sub-list of fuzzy matched file names
        self.show_hidden || !file_info.is_hidden
    }

    pub fn get_file_list_for_rendering(&self) -> impl Iterator<Item = (usize, &PathBuf)> {
        self.current_dir_files
            .iter()
            .enumerate()
            .filter(|(_, file_info)| self.is_file_visible(file_info))
            .map(|(idx, file_info)| (idx, &file_info.path))
    }

    pub fn load_file_explorer(&mut self, app_event_sender: Sender<AppEvent>) {
        self.current_dir_files = vec![];
        self.selected_dir_file = None;
        tokio::spawn(Self::fetch_dir_files(
            self.current_dir.clone(),
            app_event_sender.clone(),
        ));
        self.start_file_watcher(app_event_sender.clone());
    }

    pub async fn handle_file_system_event(
        &mut self,
        event: &FileSystemEvent,
        app_event_sender: Sender<AppEvent>,
    ) {
        match event {
            FileSystemEvent::HandleFileUpdate { event } => {
                self.handle_file_system_update(event, app_event_sender)
                    .await
            }
            FileSystemEvent::OpenFile => self.open_file(app_event_sender).await,

            FileSystemEvent::MoveOutOfDir => self.move_out_of_dir(app_event_sender).await,

            FileSystemEvent::NextItem => {
                self.update_file_selection(UpdateSelectedFileAction::Next)
                    .await
            }

            FileSystemEvent::PrevItem => {
                self.update_file_selection(UpdateSelectedFileAction::Prev)
                    .await
            }

            FileSystemEvent::LoadFile { file_info } => {
                self.handle_file_system_load(file_info).await
            }

            FileSystemEvent::RenameFile {
                current_file,
                renamed_file,
            } => {
                self.handle_file_system_rename(current_file, renamed_file)
                    .await
            }

            FileSystemEvent::DeleteFile { path } => self.handle_file_system_delete(path).await,

            FileSystemEvent::ToggleShowHiddenFiles => self.toggle_show_hidden_files().await,
        }
    }

    async fn handle_file_system_update(
        &mut self,
        event: &notify::Event,
        app_event_sender: Sender<AppEvent>,
    ) {
        match event.kind {
            EventKind::Create(_) => {
                for path_buf in &event.paths {
                    let _ = app_event_sender
                        .send(AppEvent::FilesystemLoad {
                            file_info: FileInfo {
                                path: path_buf.clone(),
                                is_hidden: Self::is_hidden(path_buf).await,
                            },
                        })
                        .await
                        .inspect_err(|e| {
                            error!(
                                "Error occurred while trying to load file {}: {}",
                                path_buf.display(),
                                e
                            )
                        });
                }
            }

            EventKind::Remove(_) => {
                for path_buf in &event.paths {
                    let _ = app_event_sender
                        .send(AppEvent::FilesystemDelete {
                            deleted_path: path_buf.clone(),
                        })
                        .await
                        .inspect_err(|e| {
                            error!(
                                "Error occurred while trying to load file {}: {}",
                                path_buf.display(),
                                e
                            )
                        });
                }
            }
            EventKind::Modify(kind) => {
                if let ModifyKind::Name(rename_mode) = kind {
                    match rename_mode {
                        RenameMode::To => {
                            for path_buf in &event.paths {
                                let _ = app_event_sender
                                    .send(AppEvent::FilesystemLoad {
                                        file_info: FileInfo {
                                            path: path_buf.clone(),
                                            is_hidden: Self::is_hidden(path_buf).await,
                                        },
                                    })
                                    .await
                                    .inspect_err(|e| {
                                        error!(
                                            "Error occurred while trying to load file {}: {}",
                                            path_buf.display(),
                                            e
                                        )
                                    });
                            }
                        }

                        RenameMode::From => {
                            for path_buf in &event.paths {
                                let _ = app_event_sender
                                    .send(AppEvent::FilesystemDelete {
                                        deleted_path: path_buf.clone(),
                                    })
                                    .await
                                    .inspect_err(|e| {
                                        error!(
                                            "Error occurred while trying to load file {}: {}",
                                            path_buf.display(),
                                            e
                                        )
                                    });
                            }
                        }

                        RenameMode::Both => {
                            if event.paths.len() != 2 {
                                error!(
                                    "Unexpected number of paths recieved in Rename event: {:?}",
                                    event.paths
                                );
                            }
                            let _ = app_event_sender
                                .send(AppEvent::FilesystemDelete {
                                    deleted_path: event.paths[0].clone(),
                                })
                                .await
                                .inspect_err(|e| {
                                    error!(
                                        "Error occurred while trying to load file {}: {}",
                                        event.paths[0].display(),
                                        e
                                    )
                                });
                            let _ = app_event_sender
                                .send(AppEvent::FilesystemLoad {
                                    file_info: FileInfo {
                                        path: event.paths[1].clone(),
                                        is_hidden: Self::is_hidden(&event.paths[0]).await,
                                    },
                                })
                                .await
                                .inspect_err(|e| {
                                    error!(
                                        "Error occurred while trying to load file {}: {}",
                                        event.paths[1].display(),
                                        e
                                    )
                                });
                        }

                        _ => {
                            error!(
                                "Unknown rename mode event recieved on path: {:?}, event: {:?}",
                                event.paths, rename_mode
                            );
                        }
                    }
                }
            }
            kind => {
                warn!(
                    "Recieved file-watcher event for an unwatched event-kind: {:?}",
                    kind
                )
            }
        }
    }

    async fn open_file(&mut self, app_event_sender: Sender<AppEvent>) {
        if let Some((_, path)) = &self.selected_dir_file {
            if path.is_dir() {
                self.current_dir = path.clone();
                if let Err(e) = app_event_sender.send(AppEvent::DirUpdate).await {
                    error!("Failed to send Dir updated event, {}", e);
                }
            } else {
                let path_cloned = path.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(e) = open::that_detached(path_cloned.clone()) {
                        error!(
                            "Error occured when trying to open file: {}, {}",
                            path_cloned.display(),
                            e
                        );
                    }
                })
                .await
                .inspect_err(|e| {
                    error!(
                        "Error occured when trying to open file: {}, {}",
                        path.display(),
                        e
                    )
                })
                .inspect_err(|e| {
                    error!(
                        "Error occurred while trying to open path {}: {}",
                        path.display(),
                        e
                    )
                });
            }
        }
    }

    async fn move_out_of_dir(&mut self, app_event_sender: Sender<AppEvent>) {
        if let Some(_) = self.current_dir.parent() {
            self.current_dir.pop();
            if let Err(e) = app_event_sender.send(AppEvent::DirUpdate).await {
                error!("Failed to send Dir updated event, {}", e);
            }
        }
    }

    async fn update_file_selection(&mut self, action: UpdateSelectedFileAction) {
        let num_files = self.current_dir_files.len();
        if num_files == 0 {
            self.selected_dir_file = None;
            return;
        }

        let mut curr_idx = 0;
        let mut next_selected_file = None;

        if let &Some((idx, _)) = &self.selected_dir_file {
            curr_idx = idx;
        }
        if action == UpdateSelectedFileAction::FindNextEligible
            && self.is_file_visible(&self.current_dir_files[curr_idx])
        {
            next_selected_file = Some(curr_idx);
        } else {
            let mut next_idx = if action == UpdateSelectedFileAction::Prev {
                (curr_idx + num_files - 1) % num_files
            } else {
                (curr_idx + 1) % num_files
            };
            while next_idx != curr_idx {
                if self.is_file_visible(&self.current_dir_files[next_idx]) {
                    next_selected_file = Some(next_idx);
                    break;
                }
                next_idx = if action == UpdateSelectedFileAction::Prev {
                    (next_idx + num_files - 1) % num_files
                } else {
                    (next_idx + 1) % num_files
                };
            }
            if next_selected_file.is_none()
                && self.is_file_visible(&self.current_dir_files[curr_idx])
            {
                next_selected_file = Some(curr_idx);
            }
        }
        self.selected_dir_file =
            next_selected_file.map(|idx| (idx, self.current_dir_files[idx].path.clone()));
    }

    async fn toggle_show_hidden_files(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.update_file_selection(UpdateSelectedFileAction::FindNextEligible)
            .await;
    }

    async fn handle_file_system_load(&mut self, file_info: &FileInfo) {
        if !(file_info.path != self.current_dir
            && file_info.path.parent().unwrap_or(&file_info.path) == &self.current_dir)
        {
            warn!(
                "Recieved File load event for file not in current directory: {}",
                file_info.path.display()
            );
        }

        match self
            .current_dir_files
            .binary_search_by(|elem| elem.path.cmp(&file_info.path))
        {
            // File not present
            Err(idx) => {
                self.current_dir_files.insert(idx, file_info.clone());
            }

            // File already present, update it with latest file_info
            Ok(idx) => {
                self.current_dir_files[idx] = file_info.clone();
            }
        }
        if self.selected_dir_file.is_none() {
            self.update_file_selection(UpdateSelectedFileAction::FindNextEligible)
                .await;
        }
    }

    async fn handle_file_system_rename(
        &mut self,
        original_path: &PathBuf,
        new_file_info: &FileInfo,
    ) {
        self.handle_file_system_delete(original_path).await;
        self.handle_file_system_load(new_file_info).await;
    }

    async fn handle_file_system_delete(&mut self, deleted_path: &PathBuf) {
        if !(deleted_path != &self.current_dir
            && deleted_path.parent().unwrap_or(deleted_path) == &self.current_dir)
        {
            warn!(
                "Recieved File delete event for file not in current directory: {}",
                deleted_path.display()
            );
        }

        match self
            .current_dir_files
            .binary_search_by(|elem| elem.path.cmp(deleted_path))
        {
            Err(_) => {
                warn!(
                    "Recieved delete event for file not yet loaded: {}, ignoring deletion event",
                    deleted_path.display()
                );
            }

            Ok(idx) => {
                self.current_dir_files.remove(idx);
            }
        }
    }

    fn start_file_watcher(&mut self, app_event_sender: Sender<AppEvent>) {
        self._file_watcher = None;
        if let Ok(mut watcher) = RecommendedWatcher::new(
            move |res: std::result::Result<notify::Event, notify::Error>| {
                if let Ok(event) = res {
                    let app_event = AppEvent::FilesystemUpdate {
                        filesystem_event: event,
                    };
                    if let Err(e) = app_event_sender.blocking_send(app_event) {
                        error!("Failed to send filesystem event: {}", e);
                    }
                }
            },
            Config::default().with_event_kinds(
                EventKindMask::CREATE | EventKindMask::REMOVE | EventKindMask::ALL_MODIFY,
            ),
        )
        .inspect_err(|e| error!("Failed to create a new file-watcher: {}", e))
        {
            if watcher
                .watch(&self.current_dir, notify::RecursiveMode::NonRecursive)
                .inspect_err(|e| {
                    error!(
                        "Error occured when trying to watch path {}: {}",
                        self.current_dir.display(),
                        e
                    )
                })
                .is_ok()
            {
                self._file_watcher = Some(watcher);
            }
        }
    }

    async fn fetch_dir_files(dir: PathBuf, app_event_sender: Sender<AppEvent>) {
        if let Ok(mut files) = tokio::fs::read_dir(dir)
            .await
            .inspect_err(|e| error!("Failed to read dir: {}", e))
        {
            loop {
                let dir_entry_result = files.next_entry().await;
                if let Err(e) = dir_entry_result {
                    error!("Failed in reading dir: {}", e);
                    return;
                }
                if let Ok(Some(file)) = dir_entry_result {
                    if let Err(e) = app_event_sender
                        .send(AppEvent::FilesystemLoad {
                            file_info: FileInfo {
                                path: file.path(),
                                is_hidden: Self::is_hidden(&file.path()).await,
                            },
                        })
                        .await
                    {
                        error!("Failed to send filesystem load event: {}", e);
                    }
                } else {
                    break;
                }
            }
        }
    }

    async fn is_hidden(path: &PathBuf) -> bool {
        let cloned_path = path.clone();
        match tokio::task::spawn_blocking(|| hf::is_hidden(cloned_path))
            .await
            .unwrap_or_else(|err| Err(err.into()))
        {
            Ok(is_hidden) => is_hidden,
            Err(err) => {
                error!(
                    "Failed while trying to fetch hidden attribute of file: {}, {}",
                    path.display(),
                    err
                );
                false
            }
        }
    }
}
