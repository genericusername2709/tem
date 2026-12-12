use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

pub const CURRENT_DIR_HISTORY_LIMIT: usize = 255;

#[derive(Clone, Copy)]
pub enum HistoryDirection {
    Back,
    Forward,
}

/// Tracks directory navigation stacks, bounded per-directory last-selected memory,
/// and any pending selection to restore once directory entries arrive.
pub struct DirHistory {
    back: VecDeque<PathBuf>,
    forward: VecDeque<PathBuf>,
    last_selected_by_dir: HashMap<PathBuf, PathBuf>,
    last_selected_order: VecDeque<PathBuf>,
    pending_selection: Option<PathBuf>,
}

impl Default for DirHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl DirHistory {
    pub fn new() -> Self {
        Self {
            back: VecDeque::with_capacity(CURRENT_DIR_HISTORY_LIMIT),
            forward: VecDeque::with_capacity(CURRENT_DIR_HISTORY_LIMIT),
            last_selected_by_dir: HashMap::new(),
            last_selected_order: VecDeque::with_capacity(CURRENT_DIR_HISTORY_LIMIT),
            pending_selection: None,
        }
    }

    pub fn push_bounded(stack: &mut VecDeque<PathBuf>, path: PathBuf) {
        if stack.back().is_some_and(|last| last == &path) {
            return;
        }
        if stack.len() >= CURRENT_DIR_HISTORY_LIMIT {
            stack.pop_front();
        }
        stack.push_back(path);
    }

    pub fn record_selection(&mut self, dir: &Path, selected: Option<&Path>) {
        let Some(selected_path) = selected else {
            return;
        };
        if let Some(existing) = self.last_selected_by_dir.get_mut(dir) {
            *existing = selected_path.to_path_buf();
            return;
        }
        while self.last_selected_by_dir.len() >= CURRENT_DIR_HISTORY_LIMIT {
            if let Some(oldest_dir) = self.last_selected_order.pop_front() {
                self.last_selected_by_dir.remove(&oldest_dir);
            } else {
                break;
            }
        }
        let dir_buf = dir.to_path_buf();
        self.last_selected_order.push_back(dir_buf.clone());
        self.last_selected_by_dir
            .insert(dir_buf, selected_path.to_path_buf());
    }

    pub fn push_back_clear_forward(&mut self, path: PathBuf) {
        Self::push_bounded(&mut self.back, path);
        self.forward.clear();
    }

    pub fn push_opposite(&mut self, direction: HistoryDirection, path: PathBuf) {
        match direction {
            HistoryDirection::Back => Self::push_bounded(&mut self.forward, path),
            HistoryDirection::Forward => Self::push_bounded(&mut self.back, path),
        }
    }

    pub fn pop_valid(
        &mut self,
        direction: HistoryDirection,
        current_dir: &Path,
    ) -> Result<Option<PathBuf>, String> {
        let mut skipped_missing = false;
        loop {
            let candidate = match direction {
                HistoryDirection::Back => self.back.pop_back(),
                HistoryDirection::Forward => self.forward.pop_back(),
            };
            let Some(target) = candidate else {
                return if skipped_missing {
                    let msg = match direction {
                        HistoryDirection::Back => "Previous directory no longer exists",
                        HistoryDirection::Forward => "Forward directory no longer exists",
                    };
                    Err(msg.to_string())
                } else {
                    Ok(None)
                };
            };

            if target == current_dir {
                continue;
            }
            if !target.is_dir() {
                skipped_missing = true;
                continue;
            }
            return Ok(Some(target));
        }
    }

    pub fn restore_pending_for(&mut self, dir: &Path) {
        self.pending_selection = self.last_selected_by_dir.get(dir).cloned();
    }

    pub fn set_pending_selection(&mut self, path: Option<PathBuf>) {
        self.pending_selection = path;
    }

    pub fn pending_selection(&self) -> Option<&PathBuf> {
        self.pending_selection.as_ref()
    }

    pub fn clear_pending_selection(&mut self) {
        self.pending_selection = None;
    }

    #[cfg(test)]
    pub fn back(&self) -> &VecDeque<PathBuf> {
        &self.back
    }

    #[cfg(test)]
    pub fn forward(&self) -> &VecDeque<PathBuf> {
        &self.forward
    }

    #[cfg(test)]
    pub fn push_back_raw(&mut self, path: PathBuf) {
        self.back.push_back(path);
    }

    #[cfg(test)]
    pub fn push_forward_raw(&mut self, path: PathBuf) {
        self.forward.push_back(path);
    }

    #[cfg(test)]
    pub fn last_selected_by_dir(&self) -> &HashMap<PathBuf, PathBuf> {
        &self.last_selected_by_dir
    }

    #[cfg(test)]
    pub fn last_selected_order(&self) -> &VecDeque<PathBuf> {
        &self.last_selected_order
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_bounded_deduplicates_consecutive_and_caps_capacity() {
        let mut stack = VecDeque::with_capacity(CURRENT_DIR_HISTORY_LIMIT);
        for i in 0..(CURRENT_DIR_HISTORY_LIMIT + 3) {
            let p = PathBuf::from(format!("/tmp/dir_{i}"));
            DirHistory::push_bounded(&mut stack, p.clone());
            DirHistory::push_bounded(&mut stack, p);
        }

        assert_eq!(stack.len(), CURRENT_DIR_HISTORY_LIMIT);
        assert_eq!(stack.front(), Some(&PathBuf::from("/tmp/dir_3")));
        assert_eq!(
            stack.back(),
            Some(&PathBuf::from(format!(
                "/tmp/dir_{}",
                CURRENT_DIR_HISTORY_LIMIT + 2
            )))
        );
    }

    #[test]
    fn back_forward_stacks_push_pop_and_branch_cleanly() {
        let base = std::env::temp_dir().join(format!("tem_dir_history_{}", std::process::id()));
        let dir_a = base.join("a");
        let dir_b = base.join("b");
        let dir_c = base.join("c");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::create_dir_all(&dir_c).unwrap();

        let mut history = DirHistory::new();
        history.push_back_clear_forward(dir_a.clone());
        history.push_back_clear_forward(dir_b.clone());
        assert_eq!(history.back(), &VecDeque::from([dir_a.clone(), dir_b.clone()]));
        assert!(history.forward().is_empty());

        // Pop back skips equal current_dir and pushes opposite
        assert_eq!(
            history.pop_valid(HistoryDirection::Back, &dir_c),
            Ok(Some(dir_b.clone()))
        );
        history.push_opposite(HistoryDirection::Back, dir_c.clone());
        assert_eq!(history.forward(), &VecDeque::from([dir_c.clone()]));

        // Pop forward returns dir_c, and branching clears forward
        assert_eq!(
            history.pop_valid(HistoryDirection::Forward, &dir_b),
            Ok(Some(dir_c.clone()))
        );
        history.push_opposite(HistoryDirection::Forward, dir_b.clone());
        assert!(history.forward().is_empty());

        history.push_opposite(HistoryDirection::Back, dir_c.clone());
        assert!(!history.forward().is_empty());
        history.push_back_clear_forward(dir_b);
        assert!(history.forward().is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn last_selected_evicts_oldest_and_updates_existing() {
        let mut history = DirHistory::new();
        for i in 0..(CURRENT_DIR_HISTORY_LIMIT + 4) {
            let d = PathBuf::from(format!("/tmp/h_{i}"));
            let sel = d.join("item.txt");
            history.record_selection(&d, Some(&sel));
        }

        assert_eq!(history.last_selected_by_dir().len(), CURRENT_DIR_HISTORY_LIMIT);
        assert_eq!(history.last_selected_order().len(), CURRENT_DIR_HISTORY_LIMIT);
        for i in 0..4 {
            assert!(!history
                .last_selected_by_dir()
                .contains_key(&PathBuf::from(format!("/tmp/h_{i}"))));
        }

        let target = PathBuf::from("/tmp/h_4");
        let updated = target.join("updated.txt");
        history.record_selection(&target, Some(&updated));
        history.restore_pending_for(&target);
        assert_eq!(history.pending_selection(), Some(&updated));
    }
}
