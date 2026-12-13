use std::borrow::Cow;
use std::cmp::Ordering;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::SystemTime;

use log::{error, warn};
use tokio::sync::mpsc::Sender;

use crate::app::AppEvent;
use crate::cli::Cli;

mod history;
mod launcher;
mod ops;
mod search;
mod watcher;

use history::{DirHistory, HistoryDirection};
pub use launcher::{OpenWithApp, list_apps_for_file};
#[cfg(test)]
use search::SEARCH_HISTORY_LIMIT;
use search::SearchState;
use watcher::{DirectoryWatcher, WatchAction};

pub struct FileSystem {
    current_dir: PathBuf,
    current_dir_files: Vec<FileInfo>,
    visible_indices: Vec<usize>,
    selected_dir_file: Option<(usize, FileInfo)>,
    show_hidden: bool,
    sort_mode: SortMode,

    history: DirHistory,
    search: SearchState,

    file_watcher: Option<DirectoryWatcher>,
    scan_cancel_token: Option<Arc<AtomicBool>>,
    preferred_term: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FileInfo {
    pub name: OsString,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_hidden: bool,
    pub is_executable: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
}

impl FileInfo {
    pub fn name_str(&self) -> Option<&str> {
        self.name.to_str()
    }

    pub fn name_lossy(&self) -> Cow<'_, str> {
        self.name.to_string_lossy()
    }

    pub fn extension(&self) -> Option<&str> {
        Path::new(&self.name).extension().and_then(OsStr::to_str)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Name,
    Size,
    Modified,
}

impl fmt::Display for SortMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SortMode::Name => f.write_str("Name"),
            SortMode::Size => f.write_str("Size"),
            SortMode::Modified => f.write_str("Modified"),
        }
    }
}

/// Compares two directory entries according to `mode`, always placing directories first.
pub fn cmp_entries(mode: SortMode, a: &FileInfo, b: &FileInfo) -> Ordering {
    let dir_ord = b.is_dir.cmp(&a.is_dir);
    if dir_ord != Ordering::Equal {
        return dir_ord;
    }
    let cmp_name = || {
        a.name_lossy()
            .to_lowercase()
            .cmp(&b.name_lossy().to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    };
    match mode {
        SortMode::Name => cmp_name(),
        SortMode::Size => b.size.cmp(&a.size).then_with(cmp_name),
        SortMode::Modified => b.modified.cmp(&a.modified).then_with(cmp_name),
    }
}

#[derive(PartialEq)]
enum UpdateSelectedFileAction {
    FindNextEligible,
    Next,
    Prev,
    First,
    Last,
    PageDown(usize),
    PageUp(usize),
}

impl FileSystem {
    pub fn new(cli: &Cli) -> FileSystem {
        let current_dir = if let Some(ref path) = cli.path {
            match std::fs::canonicalize(path) {
                Ok(canonical) if canonical.is_dir() => canonical,
                Ok(canonical) => {
                    warn!(
                        "Provided path is not a directory ({}), using parent directory",
                        canonical.display()
                    );
                    canonical
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| {
                            env::current_dir()
                                .inspect_err(|e| {
                                    error!("Failed to get current working directory: {}", e)
                                })
                                .unwrap_or_default()
                        })
                }
                Err(e) => {
                    error!("Failed to canonicalize path '{}': {}", path, e);
                    env::current_dir()
                        .inspect_err(|err| {
                            error!("Failed to get current working directory: {}", err)
                        })
                        .unwrap_or_default()
                }
            }
        } else {
            env::current_dir()
                .inspect_err(|e| error!("Failed to get current working directory: {}", e))
                .unwrap_or_default()
        };

        Self {
            current_dir,
            current_dir_files: vec![],
            visible_indices: vec![],
            selected_dir_file: None,
            show_hidden: false,
            sort_mode: SortMode::Name,

            history: DirHistory::new(),
            search: SearchState::new(),

            file_watcher: None,
            scan_cancel_token: None,
            preferred_term: cli.term.clone(),
        }
    }

    pub fn get_current_dir(&self) -> &PathBuf {
        &self.current_dir
    }

    pub fn get_current_search_string(&self) -> &str {
        self.search.query()
    }

    pub fn sort_mode(&self) -> SortMode {
        self.sort_mode
    }

    pub fn cycle_sort_mode(&mut self) -> bool {
        self.sort_mode = match self.sort_mode {
            SortMode::Name => SortMode::Size,
            SortMode::Size => SortMode::Modified,
            SortMode::Modified => SortMode::Name,
        };
        let mode = self.sort_mode;
        self.current_dir_files
            .sort_unstable_by(|a, b| cmp_entries(mode, a, b));
        self.reconcile_selection();
        true
    }

    pub fn entry_path(&self, info: &FileInfo) -> PathBuf {
        self.current_dir.join(&info.name)
    }

    pub fn get_selected_path(&self) -> Option<PathBuf> {
        self.selected_dir_file
            .as_ref()
            .map(|(_, f)| self.entry_path(f))
    }

    pub fn get_selected_file(&self) -> Option<&FileInfo> {
        self.selected_dir_file.as_ref().map(|(_, f)| f)
    }

    pub fn open_in_terminal(&self) -> Result<(), String> {
        launcher::open_terminal(&self.current_dir, self.preferred_term.as_deref())
    }

    pub fn open_with_app(&self, app: &OpenWithApp, target_path: &Path) -> Result<(), String> {
        launcher::launch_with_app(app, target_path, &self.current_dir)
    }

    pub fn visible_file_count(&self) -> usize {
        self.visible_indices.len()
    }

    pub fn selected_visible_index(&self) -> Option<usize> {
        let (raw_idx, _) = self.selected_dir_file.as_ref()?;
        self.visible_indices.binary_search(raw_idx).ok()
    }

    pub fn get_visible_window(&self, start: usize, len: usize) -> impl Iterator<Item = &FileInfo> {
        let end = start.saturating_add(len).min(self.visible_indices.len());
        self.visible_indices
            .get(start..end)
            .unwrap_or(&[])
            .iter()
            .map(|&idx| &self.current_dir_files[idx])
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_search_string(&mut self, query: String) {
        self.search.set_query(query);
        self.rebuild_visible_indices();
        self.update_file_selection(UpdateSelectedFileAction::FindNextEligible);
    }

    fn is_entry_visible(&self, file_info: &FileInfo) -> bool {
        if !self.show_hidden && file_info.is_hidden {
            return false;
        }
        let parsed = self.search.parsed_query();
        if !parsed.is_empty()
            && let Some(file_name) = file_info.name_str()
            && !parsed.matches(file_name)
        {
            return false;
        }
        true
    }

    fn rebuild_visible_indices(&mut self) {
        self.visible_indices.clear();
        let parsed = self.search.parsed_query();
        for (idx, file_info) in self.current_dir_files.iter().enumerate() {
            if !self.show_hidden && file_info.is_hidden {
                continue;
            }
            if !parsed.is_empty()
                && let Some(file_name) = file_info.name_str()
                && !parsed.matches(file_name)
            {
                continue;
            }
            self.visible_indices.push(idx);
        }
    }

    #[cfg(test)]
    fn is_file_visible(&self, file_info: &FileInfo) -> bool {
        self.is_entry_visible(file_info)
    }

    pub fn load_file_explorer(&mut self, app_event_sender: Sender<AppEvent>) {
        if let Some(prev) = self.scan_cancel_token.take() {
            prev.store(true, AtomicOrdering::Relaxed);
        }

        self.current_dir_files.clear();
        self.visible_indices.clear();
        self.selected_dir_file = None;
        self.history.clear_pending_selection();
        self.search.reset_query();

        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel_token = Some(Arc::clone(&cancel));
        tokio::spawn(Self::fetch_dir_files(
            self.current_dir.clone(),
            app_event_sender.clone(),
            cancel,
        ));
        self.start_file_watcher(app_event_sender);
    }

    pub fn reload_current_dir(&mut self, app_event_sender: Sender<AppEvent>) {
        let current_selection = self.get_selected_path();
        self.load_file_explorer(app_event_sender);
        self.history.set_pending_selection(current_selection);
    }

    pub fn select_next(&mut self) -> bool {
        self.update_file_selection(UpdateSelectedFileAction::Next)
    }

    pub fn select_prev(&mut self) -> bool {
        self.update_file_selection(UpdateSelectedFileAction::Prev)
    }

    pub fn select_first(&mut self) -> bool {
        self.update_file_selection(UpdateSelectedFileAction::First)
    }

    pub fn select_last(&mut self) -> bool {
        self.update_file_selection(UpdateSelectedFileAction::Last)
    }

    pub fn select_page_down(&mut self, page_size: usize) -> bool {
        self.update_file_selection(UpdateSelectedFileAction::PageDown(page_size))
    }

    pub fn select_page_up(&mut self, page_size: usize) -> bool {
        self.update_file_selection(UpdateSelectedFileAction::PageUp(page_size))
    }

    pub async fn handle_watcher_event(&mut self, event: &notify::Event) -> bool {
        let mut changed = false;
        for action in watcher::translate_notify_event(event) {
            match action {
                WatchAction::Delete(path) => {
                    changed |= self.handle_file_system_delete(&path);
                }
                WatchAction::Load(path) => {
                    let Some(parent) = path.parent() else {
                        warn!(
                            "Received File load event for file not in current directory: {}",
                            path.display()
                        );
                        continue;
                    };
                    if path == self.current_dir || parent != self.current_dir.as_path() {
                        warn!(
                            "Received File load event for file not in current directory: {}",
                            path.display()
                        );
                        continue;
                    }
                    let info = Self::build_file_info(&path).await;
                    changed |= self.handle_file_system_load(parent, info);
                }
            }
        }
        changed
    }

    fn record_current_selection(&mut self) {
        let selected = self
            .selected_dir_file
            .as_ref()
            .map(|(_, f)| self.entry_path(f));
        self.history
            .record_selection(&self.current_dir, selected.as_deref());
    }

    pub fn navigate_back(&mut self, app_event_sender: Sender<AppEvent>) -> Result<bool, String> {
        self.navigate_history(HistoryDirection::Back, app_event_sender)
    }

    pub fn navigate_forward(&mut self, app_event_sender: Sender<AppEvent>) -> Result<bool, String> {
        self.navigate_history(HistoryDirection::Forward, app_event_sender)
    }

    fn navigate_history(
        &mut self,
        direction: HistoryDirection,
        app_event_sender: Sender<AppEvent>,
    ) -> Result<bool, String> {
        let Some(target) = self.history.pop_valid(direction, &self.current_dir)? else {
            return Ok(false);
        };

        self.record_current_selection();
        let old_dir = self.current_dir.clone();
        self.history.push_opposite(direction, old_dir);
        self.current_dir = target;
        self.load_file_explorer(app_event_sender);
        self.history.restore_pending_for(&self.current_dir);
        Ok(true)
    }

    pub fn open_selected(&mut self, app_event_sender: Sender<AppEvent>) -> Result<bool, String> {
        if let Some((_, file_info)) = &self.selected_dir_file {
            if file_info.is_dir {
                let old_dir = self.current_dir.clone();
                let target_dir = self.entry_path(file_info);
                self.record_current_selection();
                self.history.push_back_clear_forward(old_dir);
                self.current_dir = target_dir;
                self.load_file_explorer(app_event_sender);
                self.history.restore_pending_for(&self.current_dir);
                return Ok(true);
            } else {
                launcher::launch_file(file_info, &self.current_dir)?;
            }
        }
        Ok(false)
    }

    pub fn execute_in_terminal(&self) -> Result<bool, String> {
        if let Some((_, file_info)) = &self.selected_dir_file {
            launcher::execute_in_terminal(
                file_info,
                &self.current_dir,
                self.preferred_term.as_deref(),
            )?;
        }
        Ok(false)
    }

    pub fn move_out_of_dir(&mut self, app_event_sender: Sender<AppEvent>) -> bool {
        let old_dir = self.current_dir.clone();
        self.record_current_selection();
        if self.current_dir.pop() {
            self.history.push_back_clear_forward(old_dir.clone());
            self.load_file_explorer(app_event_sender);
            self.history.set_pending_selection(Some(old_dir));
            return true;
        }
        false
    }

    fn update_file_selection(&mut self, action: UpdateSelectedFileAction) -> bool {
        if action != UpdateSelectedFileAction::FindNextEligible {
            self.history.clear_pending_selection();
        }
        let prev_idx = self.selected_dir_file.as_ref().map(|(idx, _)| *idx);
        let prev_name = self.selected_dir_file.as_ref().map(|(_, f)| f.name.clone());

        let vis_len = self.visible_indices.len();
        if vis_len == 0 {
            self.selected_dir_file = None;
            return prev_name.is_some();
        }

        let target_vis_pos = match action {
            UpdateSelectedFileAction::First => 0,
            UpdateSelectedFileAction::Last => vis_len - 1,
            UpdateSelectedFileAction::PageDown(page_size) => {
                let curr_pos = match &self.selected_dir_file {
                    Some((curr_idx, _)) => match self.visible_indices.binary_search(curr_idx) {
                        Ok(pos) => pos,
                        Err(insert_pos) => insert_pos.min(vis_len - 1),
                    },
                    None => 0,
                };
                curr_pos.saturating_add(page_size).min(vis_len - 1)
            }
            UpdateSelectedFileAction::PageUp(page_size) => {
                let curr_pos = match &self.selected_dir_file {
                    Some((curr_idx, _)) => match self.visible_indices.binary_search(curr_idx) {
                        Ok(pos) => pos,
                        Err(insert_pos) => insert_pos.min(vis_len - 1),
                    },
                    None => 0,
                };
                curr_pos.saturating_sub(page_size)
            }
            UpdateSelectedFileAction::FindNextEligible
            | UpdateSelectedFileAction::Next
            | UpdateSelectedFileAction::Prev => {
                if let Some((curr_idx, _)) = &self.selected_dir_file {
                    match self.visible_indices.binary_search(curr_idx) {
                        Ok(pos) => match action {
                            UpdateSelectedFileAction::FindNextEligible => pos,
                            UpdateSelectedFileAction::Next => (pos + 1) % vis_len,
                            UpdateSelectedFileAction::Prev => (pos + vis_len - 1) % vis_len,
                            _ => unreachable!(),
                        },
                        Err(insert_pos) => match action {
                            UpdateSelectedFileAction::FindNextEligible
                            | UpdateSelectedFileAction::Next => insert_pos % vis_len,
                            UpdateSelectedFileAction::Prev => (insert_pos + vis_len - 1) % vis_len,
                            _ => unreachable!(),
                        },
                    }
                } else if action == UpdateSelectedFileAction::Prev {
                    vis_len - 1
                } else {
                    0
                }
            }
        };

        let raw_idx = self.visible_indices[target_vis_pos];
        let next_file = self.current_dir_files[raw_idx].clone();
        let changed =
            prev_idx != Some(raw_idx) || prev_name.as_deref() != Some(next_file.name.as_os_str());
        self.selected_dir_file = Some((raw_idx, next_file));
        changed
    }

    pub fn toggle_show_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.rebuild_visible_indices();
        self.update_file_selection(UpdateSelectedFileAction::FindNextEligible);
    }

    fn apply_search_filter(&mut self) {
        self.history.clear_pending_selection();
        self.rebuild_visible_indices();
        self.update_file_selection(UpdateSelectedFileAction::FindNextEligible);
    }

    pub fn search_push_char(&mut self, c: char) -> bool {
        self.search.push_char(c);
        self.apply_search_filter();
        true
    }

    pub fn search_pop_char(&mut self) -> bool {
        if self.search.pop_char() {
            self.apply_search_filter();
            return true;
        }
        false
    }

    pub fn search_history_prev(&mut self) -> bool {
        if self.search.history_prev() {
            self.apply_search_filter();
            return true;
        }
        false
    }

    pub fn search_history_next(&mut self) -> bool {
        if self.search.history_next() {
            self.apply_search_filter();
            return true;
        }
        false
    }

    pub fn search_commit(&mut self) -> bool {
        self.search.commit()
    }

    pub fn search_clear(&mut self) -> bool {
        if self.search.clear() {
            self.apply_search_filter();
            return true;
        }
        false
    }

    fn reconcile_selection(&mut self) {
        self.rebuild_visible_indices();

        if let Some((idx, file)) = &mut self.selected_dir_file {
            if let Some(actual_idx) = self
                .current_dir_files
                .iter()
                .position(|elem| elem.name == file.name)
            {
                *idx = actual_idx;
                *file = self.current_dir_files[actual_idx].clone();
            } else {
                self.selected_dir_file = None;
            }
        }
        if self.selected_visible_index().is_none() {
            self.update_file_selection(UpdateSelectedFileAction::FindNextEligible);
        }
        if let Some(pending) = self.history.pending_selection().cloned()
            && self.select_path(&pending)
        {
            self.history.clear_pending_selection();
        }
    }

    fn handle_file_system_load(&mut self, dir: &Path, file_info: FileInfo) -> bool {
        if dir != self.current_dir || file_info.name.is_empty() {
            warn!(
                "Received File load event for file not in current directory: {}",
                dir.join(&file_info.name).display()
            );
            return false;
        }

        let visible = self.is_entry_visible(&file_info);
        let mode = self.sort_mode;

        if let Some(old_idx) = self
            .current_dir_files
            .iter()
            .position(|elem| elem.name == file_info.name)
        {
            if cmp_entries(mode, &self.current_dir_files[old_idx], &file_info) == Ordering::Equal {
                self.current_dir_files[old_idx] = file_info;
                match self.visible_indices.binary_search(&old_idx) {
                    Ok(pos) if !visible => {
                        self.visible_indices.remove(pos);
                    }
                    Err(pos) if visible => {
                        self.visible_indices.insert(pos, old_idx);
                    }
                    _ => {}
                }
                if visible
                    && let Some((sel_idx, sel_file)) = &mut self.selected_dir_file
                    && *sel_idx == old_idx
                {
                    *sel_file = self.current_dir_files[old_idx].clone();
                }
            } else {
                let selected_name = self.selected_dir_file.as_ref().map(|(_, f)| f.name.clone());
                self.current_dir_files.remove(old_idx);
                let new_idx = self
                    .current_dir_files
                    .partition_point(|elem| cmp_entries(mode, elem, &file_info) == Ordering::Less);
                self.current_dir_files.insert(new_idx, file_info);
                self.rebuild_visible_indices();
                if let Some(name) = selected_name {
                    self.selected_dir_file = self
                        .current_dir_files
                        .iter()
                        .position(|elem| elem.name == name)
                        .map(|i| (i, self.current_dir_files[i].clone()));
                }
            }
        } else {
            let idx = self
                .current_dir_files
                .partition_point(|elem| cmp_entries(mode, elem, &file_info) == Ordering::Less);
            self.current_dir_files.insert(idx, file_info);
            let shift_start = self.visible_indices.partition_point(|&v| v < idx);
            for v in &mut self.visible_indices[shift_start..] {
                *v += 1;
            }
            if visible {
                self.visible_indices.insert(shift_start, idx);
            }
            if let Some((sel_idx, _)) = &mut self.selected_dir_file
                && *sel_idx >= idx
            {
                *sel_idx += 1;
            }
        }

        if self.selected_visible_index().is_none() {
            self.update_file_selection(UpdateSelectedFileAction::FindNextEligible);
        }
        if let Some(pending) = self.history.pending_selection().cloned()
            && self.select_path(&pending)
        {
            self.history.clear_pending_selection();
        }
        true
    }

    pub fn handle_batch_load(&mut self, dir: PathBuf, files: Vec<FileInfo>) -> bool {
        if dir != self.current_dir {
            warn!(
                "Received file load event for non-current directory: {}",
                dir.display()
            );
            return false;
        }

        let mut incoming: Vec<FileInfo> = files
            .into_iter()
            .filter(|file| !file.name.is_empty())
            .collect();

        if incoming.is_empty() {
            return false;
        }

        incoming.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        incoming.dedup_by(|a, b| a.name == b.name);

        let mode = self.sort_mode;
        if self.current_dir_files.is_empty() {
            incoming.sort_unstable_by(|a, b| cmp_entries(mode, a, b));
            self.current_dir_files = incoming;
        } else {
            // Remove existing entries replaced by `incoming`, then two-pointer merge in `mode` order
            let mut existing = std::mem::take(&mut self.current_dir_files);
            existing.retain(|old| {
                incoming
                    .binary_search_by(|new| new.name.cmp(&old.name))
                    .is_err()
            });
            incoming.sort_unstable_by(|a, b| cmp_entries(mode, a, b));

            let mut merged = Vec::with_capacity(existing.len() + incoming.len());
            let mut old_it = existing.into_iter().peekable();
            let mut new_it = incoming.into_iter().peekable();

            while let (Some(old), Some(new)) = (old_it.peek(), new_it.peek()) {
                match cmp_entries(mode, old, new) {
                    Ordering::Less | Ordering::Equal => merged.push(old_it.next().unwrap()),
                    Ordering::Greater => merged.push(new_it.next().unwrap()),
                }
            }
            merged.extend(old_it);
            merged.extend(new_it);
            self.current_dir_files = merged;
        }

        self.reconcile_selection();
        true
    }

    fn handle_file_system_delete(&mut self, deleted_path: &Path) -> bool {
        if deleted_path.parent() != Some(self.current_dir.as_path()) {
            warn!(
                "Received File delete event for file not in current directory: {}",
                deleted_path.display()
            );
            return false;
        }
        let Some(deleted_name) = deleted_path.file_name() else {
            return false;
        };

        match self
            .current_dir_files
            .iter()
            .position(|elem| elem.name.as_os_str() == deleted_name)
        {
            None => {
                warn!(
                    "Received delete event for file not yet loaded: {}, ignoring deletion event",
                    deleted_path.display()
                );
                false
            }

            Some(removed_idx) => {
                self.current_dir_files.remove(removed_idx);
                let pos = self.visible_indices.partition_point(|&v| v < removed_idx);
                if self.visible_indices.get(pos) == Some(&removed_idx) {
                    self.visible_indices.remove(pos);
                }
                for v in &mut self.visible_indices[pos..] {
                    *v -= 1;
                }

                if let Some((sel_idx, _)) = &mut self.selected_dir_file {
                    if removed_idx < *sel_idx {
                        *sel_idx -= 1;
                    } else if removed_idx == *sel_idx {
                        if self.current_dir_files.is_empty() {
                            self.selected_dir_file = None;
                        } else {
                            let fallback_idx = removed_idx.min(self.current_dir_files.len() - 1);
                            self.selected_dir_file =
                                Some((fallback_idx, self.current_dir_files[fallback_idx].clone()));
                            self.update_file_selection(UpdateSelectedFileAction::FindNextEligible);
                        }
                    }
                }
                true
            }
        }
    }

    fn select_path(&mut self, path: &Path) -> bool {
        if path.parent() != Some(self.current_dir.as_path()) {
            return false;
        }
        let Some(file_name) = path.file_name() else {
            return false;
        };
        if let Some(raw_idx) = self
            .current_dir_files
            .iter()
            .position(|elem| elem.name.as_os_str() == file_name)
            && self.visible_indices.binary_search(&raw_idx).is_ok()
        {
            self.selected_dir_file = Some((raw_idx, self.current_dir_files[raw_idx].clone()));
            return true;
        }
        false
    }

    pub async fn delete_entry(&mut self, target_path: &Path) -> Result<(), String> {
        ops::delete_entry(target_path).await?;
        self.handle_file_system_delete(target_path);
        Ok(())
    }

    pub async fn rename_entry(
        &mut self,
        original_path: &Path,
        new_name: &str,
    ) -> Result<(), String> {
        if let Some(target_path) =
            ops::rename_entry(&self.current_dir, original_path, new_name).await?
        {
            self.handle_file_system_delete(original_path);
            let info = Self::build_file_info(&target_path).await;
            let dir = self.current_dir.clone();
            self.handle_file_system_load(&dir, info);
            self.select_path(&target_path);
        }
        Ok(())
    }

    pub async fn create_entry(&mut self, input: &str) -> Result<(), String> {
        if let Some(direct_child) = ops::create_entry(&self.current_dir, input).await? {
            let info = Self::build_file_info(&direct_child).await;
            let dir = self.current_dir.clone();
            self.handle_file_system_load(&dir, info);
            self.select_path(&direct_child);
        }
        Ok(())
    }

    fn start_file_watcher(&mut self, app_event_sender: Sender<AppEvent>) {
        if self.file_watcher.is_none() {
            self.file_watcher = DirectoryWatcher::new(app_event_sender);
        }
        if let Some(watcher) = &mut self.file_watcher {
            watcher.watch_dir(&self.current_dir);
        }
    }

    async fn fetch_dir_files(
        dir: PathBuf,
        app_event_sender: Sender<AppEvent>,
        cancel: Arc<AtomicBool>,
    ) {
        let _ = tokio::task::spawn_blocking(move || {
            if cancel.load(AtomicOrdering::Relaxed) {
                return;
            }
            let Ok(entries) =
                std::fs::read_dir(&dir).inspect_err(|e| error!("Failed to read dir: {}", e))
            else {
                return;
            };

            const BATCH_SIZE: usize = 500;
            let mut batch = Vec::with_capacity(BATCH_SIZE);

            for entry in entries {
                if cancel.load(AtomicOrdering::Relaxed) {
                    return;
                }
                match entry {
                    Ok(file) => {
                        batch.push(Self::inspect_entry(file.file_name(), &file.path()));

                        if batch.len() >= BATCH_SIZE {
                            let chunk =
                                std::mem::replace(&mut batch, Vec::with_capacity(BATCH_SIZE));
                            if app_event_sender
                                .blocking_send(AppEvent::FilesystemBatchLoad {
                                    dir: dir.clone(),
                                    files: chunk,
                                })
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                    Err(e) => error!("Failed in reading dir: {}", e),
                }
            }

            if !cancel.load(AtomicOrdering::Relaxed) && !batch.is_empty() {
                let _ = app_event_sender
                    .blocking_send(AppEvent::FilesystemBatchLoad { dir, files: batch });
            }
        })
        .await;
    }

    async fn build_file_info(path: &Path) -> FileInfo {
        let cloned_path = path.to_path_buf();
        match tokio::task::spawn_blocking(move || Self::inspect_path(&cloned_path)).await {
            Ok(file_info) => file_info,
            Err(err) => {
                error!(
                    "Failed while trying to fetch file metadata for {}: {}",
                    path.display(),
                    err
                );
                FileInfo {
                    name: path
                        .file_name()
                        .map(OsStr::to_os_string)
                        .unwrap_or_default(),
                    is_dir: false,
                    is_symlink: false,
                    is_hidden: false,
                    is_executable: false,
                    size: None,
                    modified: None,
                    accessed: None,
                }
            }
        }
    }

    fn inspect_path(path: &Path) -> FileInfo {
        let name = path
            .file_name()
            .map(OsStr::to_os_string)
            .unwrap_or_else(|| path.as_os_str().to_os_string());
        Self::inspect_entry(name, path)
    }

    fn inspect_entry(name: OsString, path: &Path) -> FileInfo {
        let sym_meta = std::fs::symlink_metadata(path).ok();
        let is_symlink = sym_meta
            .as_ref()
            .is_some_and(|m| m.file_type().is_symlink());
        let meta = std::fs::metadata(path).ok().or(sym_meta);
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size = meta.as_ref().map(|m| m.len());
        let modified = meta.as_ref().and_then(|m| m.modified().ok());
        let accessed = meta.as_ref().and_then(|m| m.accessed().ok());
        let is_hidden = hf::is_hidden(path)
            .inspect_err(|err| {
                error!(
                    "Failed while trying to fetch hidden attribute of file: {}, {}",
                    path.display(),
                    err
                );
            })
            .unwrap_or_default();

        #[cfg(unix)]
        let is_executable = {
            use std::os::unix::fs::PermissionsExt;
            meta.as_ref()
                .is_some_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        };

        #[cfg(not(unix))]
        let is_executable = is_executable::is_executable(path);

        FileInfo {
            name,
            is_dir,
            is_symlink,
            is_hidden,
            is_executable,
            size,
            modified,
            accessed,
        }
    }
}

impl Drop for FileSystem {
    fn drop(&mut self) {
        if let Some(cancel) = self.scan_cancel_token.take() {
            cancel.store(true, AtomicOrdering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use history::CURRENT_DIR_HISTORY_LIMIT;
    use notify::EventKind;
    use notify::event::{ModifyKind, RenameMode};
    use std::collections::VecDeque;

    fn make_file(name: &str, is_hidden: bool) -> FileInfo {
        FileInfo {
            name: OsString::from(name),
            is_dir: false,
            is_symlink: false,
            is_hidden,
            is_executable: false,
            size: None,
            modified: None,
            accessed: None,
        }
    }

    fn make_fs_with_files(dir: &Path, files: Vec<FileInfo>) -> FileSystem {
        let cli = Cli::parse_from(["tem"]);
        let mut fs = FileSystem::new(&cli);
        fs.current_dir = dir.to_path_buf();
        fs.current_dir_files = files;
        fs.rebuild_visible_indices();
        fs
    }

    #[test]
    fn is_file_visible_matches_search_query_against_filename() {
        let dir = PathBuf::from("/tmp/test_dir");
        let main_rs = make_file("main.rs", false);
        let cargo_toml = make_file("Cargo.toml", false);

        let mut fs = make_fs_with_files(&dir, vec![main_rs.clone(), cargo_toml.clone()]);

        fs.search.set_query("main".to_string());
        assert!(fs.is_file_visible(&main_rs));
        assert!(!fs.is_file_visible(&cargo_toml));

        fs.search.set_query(".rs".to_string());
        assert!(fs.is_file_visible(&main_rs));
        assert!(!fs.is_file_visible(&cargo_toml));
    }

    #[test]
    fn handle_file_system_delete_ignores_out_of_dir_path() {
        let dir = PathBuf::from("/tmp/test_dir");
        let a = make_file("a.txt", false);
        let b = make_file("b.txt", false);
        let mut fs = make_fs_with_files(&dir, vec![a.clone(), b.clone()]);
        fs.selected_dir_file = Some((0, a.clone()));

        let outside = PathBuf::from("/tmp/other_dir/a.txt");
        fs.handle_file_system_delete(&outside);

        assert_eq!(fs.current_dir_files.len(), 2);
        assert_eq!(fs.selected_dir_file.as_ref().map(|(i, _)| *i), Some(0));
        assert_eq!(
            fs.selected_dir_file.as_ref().map(|(_, f)| &f.name),
            Some(&a.name)
        );
    }

    #[test]
    fn handle_file_system_delete_decrements_selection_when_before_selected() {
        let dir = PathBuf::from("/tmp/test_dir");
        let a = make_file("a.txt", false);
        let b = make_file("b.txt", false);
        let c = make_file("c.txt", false);
        let mut fs = make_fs_with_files(&dir, vec![a.clone(), b.clone(), c.clone()]);
        fs.selected_dir_file = Some((2, c.clone()));

        fs.handle_file_system_delete(&dir.join("a.txt"));

        assert_eq!(fs.current_dir_files.len(), 2);
        let (sel_idx, sel_file) = fs
            .selected_dir_file
            .as_ref()
            .expect("selection should remain");
        assert_eq!(*sel_idx, 1);
        assert_eq!(sel_file.name, c.name);
    }

    #[test]
    fn handle_file_system_delete_updates_selection_when_selected_is_deleted() {
        let dir = PathBuf::from("/tmp/test_dir");
        let a = make_file("a.txt", false);
        let b = make_file("b.txt", false);
        let c = make_file("c.txt", false);

        // Middle item deleted -> moves to next item ("c.txt" at index 1)
        let mut fs = make_fs_with_files(&dir, vec![a.clone(), b.clone(), c.clone()]);
        fs.selected_dir_file = Some((1, b.clone()));
        fs.handle_file_system_delete(&dir.join("b.txt"));
        let (sel_idx, sel_file) = fs
            .selected_dir_file
            .as_ref()
            .expect("selection should remain");
        assert_eq!(*sel_idx, 1);
        assert_eq!(sel_file.name, c.name);

        // Last item deleted -> falls back to new last item ("a.txt" at index 0)
        fs.handle_file_system_delete(&dir.join("c.txt"));
        let (sel_idx, sel_file) = fs
            .selected_dir_file
            .as_ref()
            .expect("selection should remain");
        assert_eq!(*sel_idx, 0);
        assert_eq!(sel_file.name, a.name);

        // Only item deleted -> selection becomes None
        fs.handle_file_system_delete(&dir.join("a.txt"));
        assert!(fs.current_dir_files.is_empty());
        assert!(fs.selected_dir_file.is_none());
    }

    #[tokio::test]
    async fn handle_file_system_update_rename_both_short_paths_does_not_panic() {
        let dir = PathBuf::from("/tmp/test_dir");
        let a = make_file("a.txt", false);
        let mut fs = make_fs_with_files(&dir, vec![a.clone()]);
        fs.selected_dir_file = Some((0, a.clone()));

        let mut event = notify::Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)));
        event.paths = vec![dir.join("a.txt")];
        fs.handle_watcher_event(&event).await;

        assert_eq!(fs.current_dir_files.len(), 1);
    }

    #[test]
    fn new_with_relative_path_canonicalizes_and_can_pop() {
        let cli = Cli::parse_from(["tem", "--path", "."]);
        let mut fs = FileSystem::new(&cli);
        assert!(fs.get_current_dir().is_absolute());
        assert!(fs.current_dir.pop());
    }

    #[test]
    fn handle_file_system_batched_load_sorts_dedups_filters_merges_and_updates_selection() {
        let dir = PathBuf::from("/tmp/test_dir");
        let other_dir = PathBuf::from("/tmp/other_dir");

        let b_old = FileInfo {
            name: OsString::from("b.txt"),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_executable: false,
            size: None,
            modified: None,
            accessed: None,
        };
        let d = make_file("d.txt", false);

        let mut fs = make_fs_with_files(&dir, vec![b_old, d.clone()]);
        fs.selected_dir_file = Some((1, d.clone()));

        let b_new = FileInfo {
            name: OsString::from("b.txt"),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_executable: true,
            size: None,
            modified: None,
            accessed: None,
        };
        let c = make_file("c.txt", false);
        let a = make_file("a.txt", false);
        let a_dup = FileInfo {
            name: OsString::from("a.txt"),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_executable: true,
            size: None,
            modified: None,
            accessed: None,
        };
        let empty_name = make_file("", false);

        // Batch for a different directory is ignored in O(1)
        assert!(!fs.handle_batch_load(other_dir, vec![make_file("outside.txt", false)]));
        assert_eq!(fs.current_dir_files.len(), 2);

        // Incoming batch is unsorted, has duplicates, empty-name entries, and overlaps with `b.txt`
        assert!(fs.handle_batch_load(dir.clone(), vec![c, b_new, empty_name, a, a_dup]));

        let names: Vec<_> = fs
            .current_dir_files
            .iter()
            .map(|f| f.name_str().unwrap())
            .collect();
        assert_eq!(names, vec!["a.txt", "b.txt", "c.txt", "d.txt"]);

        // Two-pointer merge prefers newer incoming item on duplicate name `b.txt`
        assert!(fs.current_dir_files[1].is_executable);

        // Selected item `d.txt` index updated from 1 -> 3
        let (sel_idx, sel_file) = fs
            .selected_dir_file
            .as_ref()
            .expect("selection should remain");
        assert_eq!(*sel_idx, 3);
        assert_eq!(sel_file.name, d.name);
    }

    #[test]
    fn update_file_selection_wraps_skips_hidden_and_handles_toggle_show_hidden() {
        let dir = PathBuf::from("/tmp/test_dir");
        let hidden_a = make_file(".a", true);
        let b = make_file("b.txt", false);
        let hidden_c = make_file(".c", true);
        let d = make_file("d.txt", false);

        let mut fs = make_fs_with_files(
            &dir,
            vec![hidden_a.clone(), b.clone(), hidden_c.clone(), d.clone()],
        );
        fs.selected_dir_file = Some((1, b.clone()));

        // Next skips `.c` and lands on `d.txt` (index 3)
        fs.update_file_selection(UpdateSelectedFileAction::Next);
        assert_eq!(fs.selected_dir_file.as_ref().map(|(i, _)| *i), Some(3));

        // Next wraps around, skips `.a`, and lands on `b.txt` (index 1)
        fs.update_file_selection(UpdateSelectedFileAction::Next);
        assert_eq!(fs.selected_dir_file.as_ref().map(|(i, _)| *i), Some(1));

        // Prev wraps backward, skips `.a` and `.c`, and lands on `d.txt` (index 3)
        fs.update_file_selection(UpdateSelectedFileAction::Prev);
        assert_eq!(fs.selected_dir_file.as_ref().map(|(i, _)| *i), Some(3));

        // Enable hidden files, select `.c` (index 2), then toggle hidden off
        fs.toggle_show_hidden();
        assert!(fs.show_hidden);
        fs.selected_dir_file = Some((2, hidden_c));

        fs.toggle_show_hidden();
        assert!(!fs.show_hidden);
        // Selection moves to next eligible visible file (`d.txt` at index 3)
        let (sel_idx, sel_file) = fs
            .selected_dir_file
            .as_ref()
            .expect("selection should remain");
        assert_eq!(*sel_idx, 3);
        assert_eq!(sel_file.name, d.name);
    }

    #[test]
    fn visible_cache_window_and_search_stay_synchronized() {
        let dir = PathBuf::from("/tmp/test_dir");
        let a = make_file("alpha.rs", false);
        let hidden = make_file(".secret.rs", true);
        let b = make_file("beta.txt", false);
        let c = make_file("gamma.rs", false);

        let mut fs = make_fs_with_files(&dir, vec![]);
        assert_eq!(fs.visible_file_count(), 0);
        assert_eq!(fs.selected_visible_index(), None);

        // Batch load populates visible_indices (skipping hidden) and selects first visible
        assert!(fs.handle_batch_load(dir.clone(), vec![c.clone(), hidden, b.clone(), a.clone()]));
        assert_eq!(fs.visible_file_count(), 3);
        assert_eq!(fs.selected_visible_index(), Some(0));

        // Window slicing returns only requested range
        let window_names: Vec<_> = fs
            .get_visible_window(1, 2)
            .map(|f| f.name_str().unwrap())
            .collect();
        assert_eq!(window_names, vec!["beta.txt", "gamma.rs"]);

        // Search narrows visible_indices and updates selection to first match
        fs.set_search_string(".rs".to_string());
        assert_eq!(fs.visible_file_count(), 2);
        assert_eq!(fs.selected_visible_index(), Some(0));
        assert_eq!(
            fs.selected_dir_file.as_ref().map(|(_, f)| &f.name),
            Some(&a.name)
        );

        // Deleting a visible match updates visible_indices and selection
        assert!(fs.handle_file_system_delete(&dir.join("alpha.rs")));
        assert_eq!(fs.visible_file_count(), 1);
        assert_eq!(fs.selected_visible_index(), Some(0));
        assert_eq!(
            fs.selected_dir_file.as_ref().map(|(_, f)| &f.name),
            Some(&c.name)
        );

        // Toggling show_hidden adds `.secret.rs` into visible_indices while keeping `gamma.rs` selected
        fs.toggle_show_hidden();
        assert_eq!(fs.visible_file_count(), 2);
        assert_eq!(fs.selected_visible_index(), Some(1));
    }

    #[test]
    fn inspect_path_reads_real_workspace_entries() {
        let cargo_info = FileSystem::inspect_path(Path::new("Cargo.toml"));
        assert!(!cargo_info.is_dir);
        assert!(!cargo_info.is_hidden);
        assert!(cargo_info.size.is_some_and(|s| s > 0));
        assert!(cargo_info.modified.is_some());
        assert!(cargo_info.accessed.is_some());

        let src_info = FileSystem::inspect_path(Path::new("src"));
        assert!(src_info.is_dir);
        assert!(!src_info.is_hidden);
        assert!(src_info.modified.is_some());
        assert!(src_info.accessed.is_some());
    }

    #[tokio::test]
    async fn fetch_dir_files_respects_pre_cancelled_token() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let cancel = Arc::new(AtomicBool::new(true));

        FileSystem::fetch_dir_files(PathBuf::from("."), tx, cancel).await;
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn handle_file_system_update_returns_false_for_ignored_and_true_for_delete() {
        use notify::event::DataChange;

        let dir = PathBuf::from("/tmp/test_dir");
        let a = make_file("a.txt", false);
        let mut fs = make_fs_with_files(&dir, vec![a.clone()]);
        fs.selected_dir_file = Some((0, a.clone()));

        let mut data_ev =
            notify::Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)));
        data_ev.paths = vec![dir.join("a.txt")];
        assert!(!fs.handle_watcher_event(&data_ev).await);

        let mut remove_ev = notify::Event::new(EventKind::Remove(notify::event::RemoveKind::File));
        remove_ev.paths = vec![dir.join("a.txt")];
        assert!(fs.handle_watcher_event(&remove_ev).await);
        assert_eq!(fs.visible_file_count(), 0);
    }

    #[test]
    fn search_input_and_history_navigation() {
        let dir = PathBuf::from("/tmp/test_dir");
        let a = make_file("alpha.rs", false);
        let b = make_file("beta.txt", false);
        let c = make_file("cargo.toml", false);
        let mut fs = make_fs_with_files(&dir, vec![a, b, c]);

        // Empty history / pop on empty returns false
        assert!(!fs.search_history_prev());
        assert!(!fs.search_history_next());
        assert!(!fs.search_pop_char());
        assert!(!fs.search_clear());

        // Type ".rs" and commit
        assert!(fs.search_push_char('.'));
        assert!(fs.search_push_char('r'));
        assert!(fs.search_push_char('s'));
        assert_eq!(fs.get_current_search_string(), ".rs");
        assert_eq!(fs.visible_file_count(), 1);
        assert!(fs.search_commit());
        assert_eq!(fs.search.history(), &VecDeque::from([".rs".to_string()]));

        // Duplicate consecutive commit and empty/whitespace commit are ignored
        assert!(fs.search_commit());
        assert_eq!(fs.search.history().len(), 1);
        assert!(fs.search_clear());
        assert!(fs.search_push_char(' '));
        assert!(fs.search_commit());
        assert_eq!(fs.search.history().len(), 1);

        // Type "beta" and commit -> history is [".rs", "beta"]
        assert!(fs.search_clear());
        for ch in "beta".chars() {
            assert!(fs.search_push_char(ch));
        }
        assert!(fs.search_commit());
        assert_eq!(
            fs.search.history(),
            &VecDeque::from([".rs".to_string(), "beta".to_string()])
        );

        // Clear, type partial draft "ca", then browse history with Prev/Next
        assert!(fs.search_clear());
        assert!(fs.search_push_char('c'));
        assert!(fs.search_push_char('a'));
        assert_eq!(fs.visible_file_count(), 1);

        // Up -> "beta"
        assert!(fs.search_history_prev());
        assert_eq!(fs.get_current_search_string(), "beta");
        assert_eq!(fs.visible_file_count(), 1);

        // Up -> ".rs"
        assert!(fs.search_history_prev());
        assert_eq!(fs.get_current_search_string(), ".rs");

        // Up at oldest -> false
        assert!(!fs.search_history_prev());
        assert_eq!(fs.get_current_search_string(), ".rs");

        // Down -> "beta"
        assert!(fs.search_history_next());
        assert_eq!(fs.get_current_search_string(), "beta");

        // Down past newest -> restores draft "ca"
        assert!(fs.search_history_next());
        assert_eq!(fs.get_current_search_string(), "ca");
        assert!(!fs.search_history_next());

        // Typing while browsing resets cursor/draft
        assert!(fs.search_history_prev());
        assert_eq!(fs.get_current_search_string(), "beta");
        assert!(fs.search_pop_char());
        assert_eq!(fs.get_current_search_string(), "bet");
        assert!(!fs.search.is_browsing_history());
        assert!(!fs.search.has_draft());

        // Clear restores all files
        assert!(fs.search_clear());
        assert_eq!(fs.get_current_search_string(), "");
        assert_eq!(fs.visible_file_count(), 3);
    }

    #[test]
    fn search_history_respects_capacity_limit() {
        let dir = PathBuf::from("/tmp/test_dir");
        let mut fs = make_fs_with_files(&dir, vec![]);

        for i in 0..(SEARCH_HISTORY_LIMIT + 5) {
            fs.set_search_string(format!("query_{i}"));
            assert!(fs.search_commit());
        }

        assert_eq!(fs.search.history().len(), SEARCH_HISTORY_LIMIT);
        assert_eq!(
            fs.search.history().front().map(String::as_str),
            Some("query_5")
        );
        assert_eq!(
            fs.search.history().back().map(String::as_str),
            Some(format!("query_{}", SEARCH_HISTORY_LIMIT + 4).as_str())
        );
    }

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_temp_fs(suffix: &str) -> (TempDirGuard, FileSystem) {
        let dir = std::env::temp_dir().join(format!("tem_test_{}_{suffix}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        let cli = Cli::parse_from(["tem", "--path", canonical.to_str().unwrap()]);
        let fs = FileSystem::new(&cli);
        (TempDirGuard(canonical), fs)
    }

    #[tokio::test]
    async fn create_entry_creates_file_dir_nested_and_rejects_invalid_or_existing() {
        let (guard, mut fs) = make_temp_fs("create_entry");

        // Empty string is a no-op
        assert!(fs.create_entry("   ").await.is_ok());
        assert_eq!(fs.visible_file_count(), 0);

        // File creation
        assert!(fs.create_entry("note.txt").await.is_ok());
        assert!(guard.0.join("note.txt").is_file());
        assert_eq!(fs.get_selected_path(), Some(guard.0.join("note.txt")));

        // Directory creation via trailing `/`
        assert!(fs.create_entry("docs/").await.is_ok());
        assert!(guard.0.join("docs").is_dir());
        assert_eq!(fs.get_selected_path(), Some(guard.0.join("docs")));

        // Nested file creation adds direct child (`nested`) into current dir view
        assert!(fs.create_entry("nested/inner.txt").await.is_ok());
        assert!(guard.0.join("nested/inner.txt").is_file());
        assert_eq!(fs.get_selected_path(), Some(guard.0.join("nested")));

        // Duplicate rejected
        let dup = fs.create_entry("note.txt").await;
        assert!(dup.is_err());

        // Traversal, absolute path, and bare `/` rejected
        assert!(fs.create_entry("../escape.txt").await.is_err());
        assert!(fs.create_entry("/abs_bad").await.is_err());
        assert!(fs.create_entry("/").await.is_err());
    }

    #[tokio::test]
    async fn rename_entry_renames_file_updates_selection_and_rejects_invalid_or_existing() {
        let (guard, mut fs) = make_temp_fs("rename_entry");

        assert!(fs.create_entry("old.txt").await.is_ok());
        assert!(fs.create_entry("existing.txt").await.is_ok());

        let old_path = guard.0.join("old.txt");
        let new_path = guard.0.join("new.txt");

        // Rename `old.txt` -> `new.txt`
        assert!(fs.rename_entry(&old_path, "new.txt").await.is_ok());
        assert!(!old_path.exists());
        assert!(new_path.is_file());
        assert_eq!(fs.get_selected_path(), Some(new_path.clone()));

        // Same-name rename is a no-op
        assert!(fs.rename_entry(&new_path, "new.txt").await.is_ok());

        // Duplicate target rejected without overwriting
        assert!(fs.rename_entry(&new_path, "existing.txt").await.is_err());
        assert!(new_path.is_file());

        // Invalid names rejected
        assert!(fs.rename_entry(&new_path, "   ").await.is_err());
        assert!(fs.rename_entry(&new_path, ".").await.is_err());
        assert!(fs.rename_entry(&new_path, "..").await.is_err());
        assert!(fs.rename_entry(&new_path, "sub/file.txt").await.is_err());
    }

    #[tokio::test]
    async fn history_back_forward_branching_and_selection_restore() {
        let (guard, mut fs) = make_temp_fs("history_nav");
        let root = guard.0.clone();
        let dir_a = root.join("a");
        let dir_b = dir_a.join("b");
        let dir_c = root.join("c");
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::create_dir_all(&dir_c).unwrap();

        let (tx, _rx) = tokio::sync::mpsc::channel(16);

        // Load root and select `a`
        let a_info = FileSystem::inspect_path(&dir_a);
        let c_info = FileSystem::inspect_path(&dir_c);
        fs.handle_batch_load(root.clone(), vec![c_info.clone(), a_info.clone()]);
        assert_eq!(fs.get_selected_path(), Some(dir_a.clone()));

        // Enter `a`
        assert_eq!(fs.open_selected(tx.clone()), Ok(true));
        assert_eq!(fs.get_current_dir(), &dir_a);
        assert_eq!(fs.history.back(), &VecDeque::from([root.clone()]));
        assert!(fs.history.forward().is_empty());

        // Load `a` and enter `b`
        let b_info = FileSystem::inspect_path(&dir_b);
        fs.handle_batch_load(dir_a.clone(), vec![b_info.clone()]);
        assert_eq!(fs.open_selected(tx.clone()), Ok(true));
        assert_eq!(fs.get_current_dir(), &dir_b);
        assert_eq!(
            fs.history.back(),
            &VecDeque::from([root.clone(), dir_a.clone()])
        );

        // Back -> `a`, pending_selection restores `b` when batch arrives
        assert_eq!(fs.navigate_back(tx.clone()), Ok(true));
        assert_eq!(fs.get_current_dir(), &dir_a);
        assert_eq!(fs.history.forward(), &VecDeque::from([dir_b.clone()]));
        assert_eq!(fs.history.pending_selection(), Some(&dir_b));
        fs.handle_batch_load(dir_a.clone(), vec![b_info.clone()]);
        assert_eq!(fs.get_selected_path(), Some(dir_b.clone()));
        assert!(fs.history.pending_selection().is_none());

        // Back -> `root`, pending_selection restores `a` when batch arrives (even though `c` is also present)
        assert_eq!(fs.navigate_back(tx.clone()), Ok(true));
        assert_eq!(fs.get_current_dir(), &root);
        assert_eq!(
            fs.history.forward(),
            &VecDeque::from([dir_b.clone(), dir_a.clone()])
        );
        fs.handle_batch_load(root.clone(), vec![a_info.clone(), c_info.clone()]);
        assert_eq!(fs.get_selected_path(), Some(dir_a.clone()));

        // Back when empty -> Ok(false)
        assert_eq!(fs.navigate_back(tx.clone()), Ok(false));

        // Forward -> `a`
        assert_eq!(fs.navigate_forward(tx.clone()), Ok(true));
        assert_eq!(fs.get_current_dir(), &dir_a);
        assert_eq!(fs.history.back(), &VecDeque::from([root.clone()]));
        assert_eq!(fs.history.forward(), &VecDeque::from([dir_b.clone()]));

        // Branching via move_out_of_dir clears forward_history and highlights `a` in `root`
        assert!(fs.move_out_of_dir(tx));
        assert_eq!(fs.get_current_dir(), &root);
        assert!(fs.history.forward().is_empty());
        assert_eq!(fs.history.pending_selection(), Some(&dir_a));
        fs.handle_batch_load(root.clone(), vec![c_info, a_info]);
        assert_eq!(fs.get_selected_path(), Some(dir_a));
    }

    #[tokio::test]
    async fn history_skips_deleted_directories_and_reports_if_none_exist() {
        let (guard, mut fs) = make_temp_fs("history_missing");
        let root = guard.0.clone();
        let existing = root.join("existing");
        let deleted_mid = root.join("deleted_mid");
        let deleted_only = root.join("deleted_only");
        std::fs::create_dir_all(&existing).unwrap();
        std::fs::create_dir_all(&deleted_mid).unwrap();
        std::fs::create_dir_all(&deleted_only).unwrap();

        let (tx, _rx) = tokio::sync::mpsc::channel(8);

        // Forward stack only has a deleted dir -> returns Err and stays in root
        fs.history.push_forward_raw(deleted_only.clone());
        std::fs::remove_dir_all(&deleted_only).unwrap();
        assert!(fs.navigate_forward(tx.clone()).is_err());
        assert_eq!(fs.get_current_dir(), &root);
        assert!(fs.history.forward().is_empty());

        // Back stack has [existing, deleted_mid] -> skips deleted_mid and lands on existing
        fs.history.push_back_raw(existing.clone());
        fs.history.push_back_raw(deleted_mid.clone());
        std::fs::remove_dir_all(&deleted_mid).unwrap();
        assert_eq!(fs.navigate_back(tx), Ok(true));
        assert_eq!(fs.get_current_dir(), &existing);
    }

    #[test]
    fn history_respects_capacity_limit() {
        let mut stack = VecDeque::with_capacity(CURRENT_DIR_HISTORY_LIMIT);
        for i in 0..(CURRENT_DIR_HISTORY_LIMIT + 5) {
            let p = PathBuf::from(format!("/tmp/dir_{i}"));
            DirHistory::push_bounded(&mut stack, p.clone());
            // Consecutive duplicate should be ignored
            DirHistory::push_bounded(&mut stack, p);
        }
        assert_eq!(stack.len(), CURRENT_DIR_HISTORY_LIMIT);
        assert_eq!(stack.front(), Some(&PathBuf::from("/tmp/dir_5")));
        assert_eq!(
            stack.back(),
            Some(&PathBuf::from(format!(
                "/tmp/dir_{}",
                CURRENT_DIR_HISTORY_LIMIT + 4
            )))
        );
    }

    #[cfg(unix)]
    #[test]
    fn inspect_path_handles_broken_and_valid_symlinks() {
        let (guard, _fs) = make_temp_fs("symlinks");
        let root = &guard.0;

        let target_file = root.join("target.txt");
        std::fs::write(&target_file, b"hello").unwrap();
        let target_dir = root.join("target_dir");
        std::fs::create_dir(&target_dir).unwrap();

        let good_link = root.join("good_link");
        let dir_link = root.join("dir_link");
        let broken_link = root.join("broken_link");
        std::os::unix::fs::symlink(&target_file, &good_link).unwrap();
        std::os::unix::fs::symlink(&target_dir, &dir_link).unwrap();
        std::os::unix::fs::symlink(root.join("does_not_exist"), &broken_link).unwrap();

        let regular_info = FileSystem::inspect_path(&target_file);
        assert!(!regular_info.is_symlink);
        assert!(!regular_info.is_dir);

        let good_info = FileSystem::inspect_path(&good_link);
        assert!(good_info.is_symlink);
        assert!(!good_info.is_dir);
        assert_eq!(good_info.size, Some(5));

        let dir_info = FileSystem::inspect_path(&dir_link);
        assert!(dir_info.is_symlink);
        assert!(dir_info.is_dir);

        let broken_info = FileSystem::inspect_path(&broken_link);
        assert!(broken_info.is_symlink);
        assert!(!broken_info.is_dir);
        assert!(!broken_info.is_executable);
        assert!(broken_info.size.is_some());
        assert!(broken_info.modified.is_some());
        assert!(broken_info.accessed.is_some());
    }

    #[test]
    fn last_selected_by_dir_is_bounded_and_updates_existing_keys() {
        let dir = PathBuf::from("/tmp/test_dir");
        let mut fs = make_fs_with_files(&dir, vec![]);

        for i in 0..(CURRENT_DIR_HISTORY_LIMIT + 5) {
            let d = PathBuf::from(format!("/tmp/dir_{i}"));
            let f = make_file("first.txt", false);
            let p = d.join(&f.name);
            fs.history.record_selection(&d, Some(&p));
        }

        assert_eq!(
            fs.history.last_selected_by_dir().len(),
            CURRENT_DIR_HISTORY_LIMIT
        );
        assert_eq!(
            fs.history.last_selected_order().len(),
            CURRENT_DIR_HISTORY_LIMIT
        );

        for i in 0..5 {
            assert!(
                !fs.history
                    .last_selected_by_dir()
                    .contains_key(&PathBuf::from(format!("/tmp/dir_{i}")))
            );
        }
        for i in 5..(CURRENT_DIR_HISTORY_LIMIT + 5) {
            let d = PathBuf::from(format!("/tmp/dir_{i}"));
            assert_eq!(
                fs.history.last_selected_by_dir().get(&d),
                Some(&d.join("first.txt"))
            );
        }

        // Updating an existing key replaces its value without exceeding limit or evicting
        let existing_dir = PathBuf::from("/tmp/dir_5");
        let updated_file = make_file("second.txt", false);
        let updated_path = existing_dir.join(&updated_file.name);
        fs.history
            .record_selection(&existing_dir, Some(&updated_path));

        assert_eq!(
            fs.history.last_selected_by_dir().len(),
            CURRENT_DIR_HISTORY_LIMIT
        );
        assert_eq!(
            fs.history.last_selected_order().len(),
            CURRENT_DIR_HISTORY_LIMIT
        );
        assert_eq!(
            fs.history.last_selected_by_dir().get(&existing_dir),
            Some(&existing_dir.join("second.txt"))
        );
        assert!(
            fs.history
                .last_selected_by_dir()
                .contains_key(&PathBuf::from("/tmp/dir_6"))
        );
    }

    #[test]
    fn update_file_selection_returns_false_on_noop() {
        let dir = PathBuf::from("/tmp/test_dir");
        let mut empty_fs = make_fs_with_files(&dir, vec![]);
        assert!(!empty_fs.update_file_selection(UpdateSelectedFileAction::Next));
        assert!(!empty_fs.update_file_selection(UpdateSelectedFileAction::Prev));

        let single = make_file("only.txt", false);
        let mut single_fs = make_fs_with_files(&dir, vec![single.clone()]);
        single_fs.selected_dir_file = Some((0, single));
        assert!(!single_fs.update_file_selection(UpdateSelectedFileAction::Next));
        assert!(!single_fs.update_file_selection(UpdateSelectedFileAction::Prev));

        let a = make_file("a.txt", false);
        let b = make_file("b.txt", false);
        let mut two_fs = make_fs_with_files(&dir, vec![a.clone(), b]);
        two_fs.selected_dir_file = Some((0, a));
        assert!(two_fs.update_file_selection(UpdateSelectedFileAction::Next));
        assert!(two_fs.update_file_selection(UpdateSelectedFileAction::Prev));
    }

    #[test]
    fn incremental_visible_indices_updates_on_insert_update_and_delete() {
        let dir = PathBuf::from("/tmp/test_dir");
        let hidden = make_file(".hidden.rs", true);
        let alpha = make_file("alpha.rs", false);
        let beta = make_file("beta.txt", false);
        let gamma = make_file("gamma.rs", false);

        let mut fs = make_fs_with_files(&dir, vec![hidden, alpha.clone(), beta, gamma.clone()]);
        fs.set_search_string(".rs".to_string());
        // Sorted indices: 0=.hidden.rs, 1=alpha.rs, 2=beta.txt, 3=gamma.rs
        assert_eq!(fs.visible_indices, vec![1, 3]);
        // Select `gamma.rs` (raw index 3)
        fs.selected_dir_file = Some((3, gamma.clone()));

        // Insert visible `delta.rs` -> sorted at index 3, shifts `gamma.rs` to 4
        let delta = make_file("delta.rs", false);
        assert!(fs.handle_file_system_load(&dir, delta));
        assert_eq!(fs.visible_indices, vec![1, 3, 4]);
        assert_eq!(fs.selected_dir_file.as_ref().map(|(i, _)| *i), Some(4));
        let vis_names: Vec<_> = fs
            .get_visible_window(0, 10)
            .map(|f| f.name_str().unwrap())
            .collect();
        assert_eq!(vis_names, vec!["alpha.rs", "delta.rs", "gamma.rs"]);

        // Insert non-visible `aardvark.txt` (before `.hidden.rs`? '.'=46 < 'a'=97, so between `.hidden.rs` and `alpha.rs` at index 1)
        let aardvark = make_file("aardvark.txt", false);
        assert!(fs.handle_file_system_load(&dir, aardvark));
        assert_eq!(fs.visible_indices, vec![2, 4, 5]);
        assert_eq!(fs.selected_dir_file.as_ref().map(|(i, _)| *i), Some(5));

        // Update `.hidden.rs` (index 0) flipping visibility false -> true
        let unhidden = make_file(".hidden.rs", false);
        assert!(fs.handle_file_system_load(&dir, unhidden));
        assert_eq!(fs.visible_indices, vec![0, 2, 4, 5]);

        // Update selected `gamma.rs` (index 5) flipping visibility true -> false
        let hidden_gamma = make_file("gamma.rs", true);
        assert!(fs.handle_file_system_load(&dir, hidden_gamma));
        assert_eq!(fs.visible_indices, vec![0, 2, 4]);
        // Selection must move to a visible entry since `gamma.rs` is no longer visible
        assert!(fs.selected_visible_index().is_some());
        assert_ne!(
            fs.get_selected_file().and_then(FileInfo::name_str),
            Some("gamma.rs")
        );

        // Delete visible `delta.rs` (index 4) and non-visible `aardvark.txt` (index 1)
        assert!(fs.handle_file_system_delete(&dir.join("delta.rs")));
        assert_eq!(fs.visible_indices, vec![0, 2]);
        assert!(fs.handle_file_system_delete(&dir.join("aardvark.txt")));
        assert_eq!(fs.visible_indices, vec![0, 1]);

        let expected = fs.visible_indices.clone();
        fs.rebuild_visible_indices();
        assert_eq!(fs.visible_indices, expected);
    }

    fn make_entry(
        name: &str,
        is_dir: bool,
        size: Option<u64>,
        modified: Option<SystemTime>,
    ) -> FileInfo {
        FileInfo {
            name: OsString::from(name),
            is_dir,
            is_symlink: false,
            is_hidden: false,
            is_executable: false,
            size,
            modified,
            accessed: None,
        }
    }

    #[test]
    fn sort_mode_orders_dirs_first_case_insensitive_size_modified_and_preserves_selection() {
        use std::time::{Duration, UNIX_EPOCH};

        let dir = PathBuf::from("/tmp/test_dir");
        let t_old = UNIX_EPOCH + Duration::from_secs(1_000);
        let t_mid = UNIX_EPOCH + Duration::from_secs(2_000);
        let t_new = UNIX_EPOCH + Duration::from_secs(3_000);

        let dir_z = make_entry("z_dir", true, Some(10), Some(t_old));
        let dir_a = make_entry("Alpha_dir", true, Some(200), Some(t_new));
        let file_big_old = make_entry("Big.txt", false, Some(5000), Some(t_old));
        let file_small_new = make_entry("apple.txt", false, Some(100), Some(t_new));
        let file_mid = make_entry("mid.txt", false, Some(500), Some(t_mid));
        let file_upper = make_entry("Beta.txt", false, Some(500), Some(t_mid));

        let mut fs = make_fs_with_files(&dir, vec![]);
        assert_eq!(fs.sort_mode(), SortMode::Name);
        assert!(fs.handle_batch_load(
            dir.clone(),
            vec![
                file_big_old.clone(),
                dir_z.clone(),
                file_small_new.clone(),
                file_upper.clone(),
                dir_a.clone(),
                file_mid.clone(),
            ],
        ));

        let visible_names = |fs: &FileSystem| -> Vec<String> {
            fs.get_visible_window(0, 20)
                .map(|f| f.name_lossy().into_owned())
                .collect()
        };

        // Name mode: dirs first, then case-insensitive name
        assert_eq!(
            visible_names(&fs),
            vec![
                "Alpha_dir",
                "z_dir",
                "apple.txt",
                "Beta.txt",
                "Big.txt",
                "mid.txt"
            ]
        );

        // Exact tie-breaker on case-insensitive equality (`A.txt` < `a.txt` in ASCII)
        let upper_tie = make_entry("A.txt", false, None, None);
        let lower_tie = make_entry("a.txt", false, None, None);
        assert_eq!(
            cmp_entries(SortMode::Name, &upper_tie, &lower_tie),
            Ordering::Less
        );

        // Select `apple.txt`, cycle to Size (dirs first, then size descending, tie-break by Name)
        assert!(fs.select_path(&dir.join("apple.txt")));
        assert!(fs.cycle_sort_mode());
        assert_eq!(fs.sort_mode(), SortMode::Size);
        assert_eq!(
            visible_names(&fs),
            vec![
                "Alpha_dir",
                "z_dir",
                "Big.txt",
                "Beta.txt",
                "mid.txt",
                "apple.txt"
            ]
        );
        assert_eq!(fs.get_selected_path(), Some(dir.join("apple.txt")));

        // Cycle to Modified (dirs first, then newest first, tie-break by Name)
        assert!(fs.cycle_sort_mode());
        assert_eq!(fs.sort_mode(), SortMode::Modified);
        assert_eq!(
            visible_names(&fs),
            vec![
                "Alpha_dir",
                "z_dir",
                "apple.txt",
                "Beta.txt",
                "mid.txt",
                "Big.txt"
            ]
        );
        assert_eq!(fs.get_selected_path(), Some(dir.join("apple.txt")));

        // Delete, single load (re-positioning when size changes), and batch load under Size mode
        assert!(fs.cycle_sort_mode()); // Modified -> Name
        assert!(fs.cycle_sort_mode()); // Name -> Size
        assert_eq!(fs.sort_mode(), SortMode::Size);

        // Update `apple.txt` size from 100 -> 9000 so it jumps before `Big.txt`
        let apple_grown = make_entry("apple.txt", false, Some(9000), Some(t_new));
        assert!(fs.handle_file_system_load(&dir, apple_grown));
        assert_eq!(
            visible_names(&fs),
            vec![
                "Alpha_dir",
                "z_dir",
                "apple.txt",
                "Big.txt",
                "Beta.txt",
                "mid.txt"
            ]
        );
        assert_eq!(fs.get_selected_path(), Some(dir.join("apple.txt")));

        // Batch load updates `mid.txt` size from 500 -> 7000 without duplicating `mid.txt`
        let mid_grown = make_entry("mid.txt", false, Some(7000), Some(t_mid));
        assert!(fs.handle_batch_load(dir.clone(), vec![mid_grown]));
        assert_eq!(
            visible_names(&fs),
            vec![
                "Alpha_dir",
                "z_dir",
                "apple.txt",
                "mid.txt",
                "Big.txt",
                "Beta.txt"
            ]
        );

        // Delete `Big.txt` while in Size mode
        assert!(fs.handle_file_system_delete(&dir.join("Big.txt")));
        assert_eq!(
            visible_names(&fs),
            vec!["Alpha_dir", "z_dir", "apple.txt", "mid.txt", "Beta.txt"]
        );
        assert_eq!(fs.get_selected_path(), Some(dir.join("apple.txt")));
    }

    #[test]
    fn fast_navigation_selects_first_last_and_clamped_pages() {
        let dir = PathBuf::from("/tmp/test_dir");
        let mut empty_fs = make_fs_with_files(&dir, vec![]);
        assert!(!empty_fs.select_first());
        assert!(!empty_fs.select_last());
        assert!(!empty_fs.select_page_down(15));
        assert!(!empty_fs.select_page_up(15));

        let files: Vec<FileInfo> = (0..35)
            .map(|i| make_file(&format!("file_{i:02}.txt"), false))
            .collect();
        let mut fs = make_fs_with_files(&dir, vec![]);
        assert!(fs.handle_batch_load(dir, files));
        assert_eq!(fs.selected_visible_index(), Some(0));

        // Already at first -> select_first and select_page_up are no-ops
        assert!(!fs.select_first());
        assert!(!fs.select_page_up(15));

        // Page down by 15 -> 15 -> 30 -> clamped at 34 (without wrapping)
        assert!(fs.select_page_down(15));
        assert_eq!(fs.selected_visible_index(), Some(15));
        assert!(fs.select_page_down(15));
        assert_eq!(fs.selected_visible_index(), Some(30));
        assert!(fs.select_page_down(15));
        assert_eq!(fs.selected_visible_index(), Some(34));

        // Already at last -> select_last and select_page_down are no-ops
        assert!(!fs.select_last());
        assert!(!fs.select_page_down(15));

        // Page up by 15 -> 19 -> 4 -> clamped at 0 (without wrapping)
        assert!(fs.select_page_up(15));
        assert_eq!(fs.selected_visible_index(), Some(19));
        assert!(fs.select_page_up(15));
        assert_eq!(fs.selected_visible_index(), Some(4));
        assert!(fs.select_page_up(15));
        assert_eq!(fs.selected_visible_index(), Some(0));

        // Direct jump to last and back to first
        assert!(fs.select_last());
        assert_eq!(fs.selected_visible_index(), Some(34));
        assert!(fs.select_first());
        assert_eq!(fs.selected_visible_index(), Some(0));
    }

    #[tokio::test]
    async fn delete_entry_removes_files_dirs_and_symlinks_safely() {
        let (guard, mut fs) = make_temp_fs("delete_entry");
        let root = &guard.0;

        assert!(fs.create_entry("file.txt").await.is_ok());
        assert!(fs.create_entry("folder/nested.txt").await.is_ok());

        let file_path = root.join("file.txt");
        let folder_path = root.join("folder");

        assert!(fs.delete_entry(&file_path).await.is_ok());
        assert!(!file_path.exists());
        assert_eq!(fs.visible_file_count(), 1);

        assert!(fs.delete_entry(&folder_path).await.is_ok());
        assert!(!folder_path.exists());
        assert_eq!(fs.visible_file_count(), 0);

        // Deleting nonexistent entry returns Err
        assert!(fs.delete_entry(&root.join("missing.txt")).await.is_err());

        // Deleting a symlink to a directory removes only the symlink, preserving target dir
        #[cfg(unix)]
        {
            let target_dir = root.join("keep_target");
            std::fs::create_dir(&target_dir).unwrap();
            std::fs::write(target_dir.join("inner.txt"), b"data").unwrap();
            let link_path = root.join("dir_link");
            std::os::unix::fs::symlink(&target_dir, &link_path).unwrap();

            let link_info = FileSystem::inspect_path(&link_path);
            fs.handle_file_system_load(root, link_info);
            assert!(fs.delete_entry(&link_path).await.is_ok());
            assert!(link_path.symlink_metadata().is_err());
            assert!(target_dir.join("inner.txt").is_file());
        }
    }

    #[tokio::test]
    async fn reload_current_dir_preserves_pending_selection() {
        let (guard, mut fs) = make_temp_fs("reload_dir");
        let root = guard.0.clone();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::write(root.join("b.txt"), b"b").unwrap();

        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        let a_info = FileSystem::inspect_path(&root.join("a.txt"));
        let b_info = FileSystem::inspect_path(&root.join("b.txt"));
        fs.handle_batch_load(root.clone(), vec![a_info.clone(), b_info.clone()]);
        assert!(fs.select_path(&root.join("b.txt")));

        fs.reload_current_dir(tx);
        assert_eq!(fs.history.pending_selection(), Some(&root.join("b.txt")));

        fs.handle_batch_load(root.clone(), vec![a_info, b_info]);
        assert_eq!(fs.get_selected_path(), Some(root.join("b.txt")));
        assert!(fs.history.pending_selection().is_none());
    }

    #[test]
    fn new_with_file_path_uses_parent_and_nonexistent_falls_back_to_cwd() {
        let cwd = std::fs::canonicalize(".").unwrap();

        let file_cli = Cli::parse_from(["tem", "--path", "Cargo.toml"]);
        let file_fs = FileSystem::new(&file_cli);
        assert_eq!(file_fs.get_current_dir(), &cwd);

        let missing_cli =
            Cli::parse_from(["tem", "--path", "/definitely/nonexistent/path_xyz_987"]);
        let missing_fs = FileSystem::new(&missing_cli);
        assert_eq!(
            missing_fs.get_current_dir(),
            &std::env::current_dir().unwrap()
        );
    }

    #[tokio::test]
    async fn fetch_dir_files_emits_batch_for_real_directory() {
        let (guard, _fs) = make_temp_fs("fetch_real");
        let root = guard.0.clone();
        std::fs::write(root.join("one.txt"), b"1").unwrap();
        std::fs::write(root.join("two.rs"), b"2").unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let cancel = Arc::new(AtomicBool::new(false));
        FileSystem::fetch_dir_files(root.clone(), tx, cancel).await;

        let event = rx.recv().await.expect("expected batch load event");
        match event {
            AppEvent::FilesystemBatchLoad { dir, files } => {
                assert_eq!(dir, root);
                let mut names: Vec<_> = files
                    .into_iter()
                    .map(|f| f.name_lossy().into_owned())
                    .collect();
                names.sort();
                assert_eq!(names, vec!["one.txt", "two.rs"]);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
