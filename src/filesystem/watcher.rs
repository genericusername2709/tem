use std::path::{Path, PathBuf};

use log::{error, warn};
use notify::event::{ModifyKind, RenameMode};
use notify::{Config, EventKind, EventKindMask, RecommendedWatcher, Watcher};
use tokio::sync::mpsc::Sender;

use crate::app::AppEvent;

#[derive(Debug, PartialEq, Eq)]
pub enum WatchAction {
    Load(PathBuf),
    Delete(PathBuf),
}

/// Persistent filesystem watcher that reuses a single OS watcher handle across
/// directory changes via `unwatch` / `watch` and filters to structural events only.
pub struct DirectoryWatcher {
    watcher: RecommendedWatcher,
    watched_dir: Option<PathBuf>,
}

impl DirectoryWatcher {
    pub fn new(app_event_sender: Sender<AppEvent>) -> Option<Self> {
        RecommendedWatcher::new(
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
                EventKindMask::CREATE | EventKindMask::REMOVE | EventKindMask::MODIFY_NAME,
            ),
        )
        .inspect_err(|e| error!("Failed to create a new file-watcher: {}", e))
        .ok()
        .map(|watcher| Self {
            watcher,
            watched_dir: None,
        })
    }

    pub fn watch_dir(&mut self, dir: &Path) {
        if self.watched_dir.as_deref() == Some(dir) {
            return;
        }
        if let Some(prev) = self.watched_dir.take() {
            let _ = self
                .watcher
                .unwatch(&prev)
                .inspect_err(|e| warn!("Failed to unwatch {}: {}", prev.display(), e));
        }
        if self
            .watcher
            .watch(dir, notify::RecursiveMode::NonRecursive)
            .inspect_err(|e| {
                error!(
                    "Error occurred when trying to watch path {}: {}",
                    dir.display(),
                    e
                )
            })
            .is_ok()
        {
            self.watched_dir = Some(dir.to_path_buf());
        }
    }
}

pub fn translate_notify_event(event: &notify::Event) -> Vec<WatchAction> {
    match event.kind {
        EventKind::Create(_) => event
            .paths
            .iter()
            .cloned()
            .map(WatchAction::Load)
            .collect(),

        EventKind::Remove(_) => event
            .paths
            .iter()
            .cloned()
            .map(WatchAction::Delete)
            .collect(),

        EventKind::Modify(ModifyKind::Name(rename_mode)) => match rename_mode {
            RenameMode::To => event
                .paths
                .iter()
                .cloned()
                .map(WatchAction::Load)
                .collect(),

            RenameMode::From => event
                .paths
                .iter()
                .cloned()
                .map(WatchAction::Delete)
                .collect(),

            RenameMode::Both => {
                let [old_path, new_path] = event.paths.as_slice() else {
                    error!(
                        "Unexpected number of paths received in Rename event: {:?}",
                        event.paths
                    );
                    return Vec::new();
                };
                vec![
                    WatchAction::Delete(old_path.clone()),
                    WatchAction::Load(new_path.clone()),
                ]
            }

            _ => {
                error!(
                    "Unknown rename mode event received on path: {:?}, event: {:?}",
                    event.paths, rename_mode
                );
                Vec::new()
            }
        },

        EventKind::Modify(_) => Vec::new(),

        kind => {
            warn!(
                "Received file-watcher event for an unwatched event-kind: {:?}",
                kind
            );
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, DataChange, RemoveKind};

    #[test]
    fn translate_create_and_remove_events() {
        let p1 = PathBuf::from("/tmp/dir/a.txt");
        let p2 = PathBuf::from("/tmp/dir/b.txt");

        let mut create_ev = notify::Event::new(EventKind::Create(CreateKind::File));
        create_ev.paths = vec![p1.clone(), p2.clone()];
        assert_eq!(
            translate_notify_event(&create_ev),
            vec![WatchAction::Load(p1.clone()), WatchAction::Load(p2.clone())]
        );

        let mut remove_ev = notify::Event::new(EventKind::Remove(RemoveKind::File));
        remove_ev.paths = vec![p1.clone()];
        assert_eq!(
            translate_notify_event(&remove_ev),
            vec![WatchAction::Delete(p1)]
        );
    }

    #[test]
    fn translate_rename_to_and_from_events() {
        let p = PathBuf::from("/tmp/dir/renamed.txt");

        let mut to_ev = notify::Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)));
        to_ev.paths = vec![p.clone()];
        assert_eq!(
            translate_notify_event(&to_ev),
            vec![WatchAction::Load(p.clone())]
        );

        let mut from_ev =
            notify::Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)));
        from_ev.paths = vec![p.clone()];
        assert_eq!(translate_notify_event(&from_ev), vec![WatchAction::Delete(p)]);
    }

    #[test]
    fn translate_rename_both_valid_and_invalid_paths() {
        let old = PathBuf::from("/tmp/dir/old.txt");
        let new = PathBuf::from("/tmp/dir/new.txt");

        let mut valid_ev =
            notify::Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)));
        valid_ev.paths = vec![old.clone(), new.clone()];
        assert_eq!(
            translate_notify_event(&valid_ev),
            vec![WatchAction::Delete(old.clone()), WatchAction::Load(new)]
        );

        let mut short_ev =
            notify::Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)));
        short_ev.paths = vec![old];
        assert!(translate_notify_event(&short_ev).is_empty());
    }

    #[test]
    fn translate_ignores_modify_data_events() {
        let mut data_ev =
            notify::Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)));
        data_ev.paths = vec![PathBuf::from("/tmp/dir/file.txt")];
        assert!(translate_notify_event(&data_ev).is_empty());
    }

    #[test]
    fn translate_handles_unknown_rename_mode_and_unwatched_kind() {
        use notify::event::{AccessKind, AccessMode};

        let mut any_rename =
            notify::Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Any)));
        any_rename.paths = vec![PathBuf::from("/tmp/dir/a.txt")];
        assert!(translate_notify_event(&any_rename).is_empty());

        let mut access_ev = notify::Event::new(EventKind::Access(AccessKind::Open(
            AccessMode::Any,
        )));
        access_ev.paths = vec![PathBuf::from("/tmp/dir/a.txt")];
        assert!(translate_notify_event(&access_ev).is_empty());
    }

    #[tokio::test]
    async fn directory_watcher_switches_watched_dirs_without_error() {
        let base = std::env::temp_dir().join(format!("tem_watcher_test_{}", std::process::id()));
        let dir1 = base.join("d1");
        let dir2 = base.join("d2");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();

        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let mut watcher = DirectoryWatcher::new(tx).expect("watcher should initialize");
        assert_eq!(watcher.watched_dir, None);

        watcher.watch_dir(&dir1);
        assert_eq!(watcher.watched_dir.as_deref(), Some(dir1.as_path()));

        // Idempotent re-watch on same directory
        watcher.watch_dir(&dir1);
        assert_eq!(watcher.watched_dir.as_deref(), Some(dir1.as_path()));

        // Switching to a second directory unwatches dir1 and watches dir2
        watcher.watch_dir(&dir2);
        assert_eq!(watcher.watched_dir.as_deref(), Some(dir2.as_path()));

        let _ = std::fs::remove_dir_all(&base);
    }
}
