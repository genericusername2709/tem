use std::path::{Component, Path, PathBuf};

use log::error;

/// Validates and renames `original_path` inside `current_dir`.
/// Returns `Ok(None)` when the trimmed target name matches the existing filename.
pub async fn rename_entry(
    current_dir: &Path,
    original_path: &Path,
    new_name: &str,
) -> Result<Option<PathBuf>, String> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err("Name cannot be empty".to_string());
    }
    if new_name == "." || new_name == ".." || new_name.contains('/') || new_name.contains('\\') {
        return Err("Filename cannot contain path separators".to_string());
    }
    if original_path.file_name().and_then(|n| n.to_str()) == Some(new_name) {
        return Ok(None);
    }

    let target_path = current_dir.join(new_name);
    if target_path.symlink_metadata().is_ok() {
        return Err(format!("'{new_name}' already exists"));
    }

    let from = original_path.to_path_buf();
    let to = target_path.clone();
    match tokio::task::spawn_blocking(move || std::fs::rename(&from, &to)).await {
        Ok(Ok(())) => Ok(Some(target_path)),
        Ok(Err(e)) => {
            error!(
                "Failed to rename '{}' to '{}': {}",
                original_path.display(),
                target_path.display(),
                e
            );
            Err(format!("Failed to rename: {e}"))
        }
        Err(e) => {
            error!("Rename task panicked: {}", e);
            Err(format!("Failed to rename: {e}"))
        }
    }
}

/// Validates and creates a file or directory (trailing `/`) relative to `current_dir`.
/// Returns `Ok(Some(direct_child))` for the top-level entry created inside `current_dir`,
/// or `Ok(None)` when `input` is empty/whitespace.
pub async fn create_entry(current_dir: &Path, input: &str) -> Result<Option<PathBuf>, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Ok(None);
    }

    let is_dir = raw.ends_with('/');
    let rel = raw.trim_end_matches('/');
    if rel.is_empty() {
        return Err("Invalid name".to_string());
    }
    if rel.split(['/', '\\']).any(|seg| seg == "." || seg == "..") {
        return Err("Path must be relative and cannot contain '..' or '.'".to_string());
    }

    let mut first_component = None;
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(part) => {
                if first_component.is_none() {
                    first_component = Some(part.to_os_string());
                }
            }
            Component::RootDir
            | Component::Prefix(_)
            | Component::ParentDir
            | Component::CurDir => {
                return Err("Path must be relative and cannot contain '..' or '.'".to_string());
            }
        }
    }
    let Some(first_component) = first_component else {
        return Err("Invalid name".to_string());
    };

    let target_path = current_dir.join(rel);
    if target_path.symlink_metadata().is_ok() {
        return Err(format!("'{rel}' already exists"));
    }

    let target_clone = target_path.clone();
    let base_dir = current_dir.to_path_buf();
    match tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        if is_dir {
            std::fs::create_dir_all(&target_clone)
        } else {
            if let Some(parent) = target_clone.parent()
                && parent != base_dir
            {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target_clone)
                .map(|_| ())
        }
    })
    .await
    {
        Ok(Ok(())) => Ok(Some(current_dir.join(first_component))),
        Ok(Err(e)) => {
            error!("Failed to create '{}': {}", target_path.display(), e);
            Err(format!("Failed to create '{rel}': {e}"))
        }
        Err(e) => {
            error!("Create task panicked: {}", e);
            Err(format!("Failed to create '{rel}': {e}"))
        }
    }
}

/// Deletes a file, symlink, or directory (recursively) at `path`.
pub async fn delete_entry(path: &Path) -> Result<(), String> {
    let target = path.to_path_buf();
    let display_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());

    match tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        let meta = std::fs::symlink_metadata(&target)?;
        if meta.is_dir() && !meta.file_type().is_symlink() {
            std::fs::remove_dir_all(&target)
        } else {
            std::fs::remove_file(&target)
        }
    })
    .await
    {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            error!("Failed to delete '{}': {}", path.display(), e);
            Err(format!("Failed to delete '{display_name}': {e}"))
        }
        Err(e) => {
            error!("Delete task panicked: {}", e);
            Err(format!("Failed to delete '{display_name}': {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(suffix: &str) -> TempDirGuard {
        let dir = std::env::temp_dir().join(format!("tem_ops_test_{}_{suffix}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDirGuard(std::fs::canonicalize(&dir).unwrap())
    }

    #[tokio::test]
    async fn create_entry_rejects_dot_segments_and_creates_nested_dirs() {
        let guard = temp_dir("create_dot");
        let root = &guard.0;

        assert!(create_entry(root, "./foo").await.is_err());
        assert!(create_entry(root, "a/./b").await.is_err());
        assert!(create_entry(root, "a/../b").await.is_err());

        let created = create_entry(root, "a/b/c/").await.unwrap();
        assert_eq!(created, Some(root.join("a")));
        assert!(root.join("a/b/c").is_dir());
    }

    #[tokio::test]
    async fn rename_entry_trimmed_same_name_is_noop() {
        let guard = temp_dir("rename_noop");
        let root = &guard.0;
        let old = root.join("old.txt");
        std::fs::write(&old, b"hi").unwrap();

        assert_eq!(rename_entry(root, &old, " old.txt ").await, Ok(None));
        assert!(old.is_file());
    }

    #[tokio::test]
    async fn delete_entry_removes_nested_dir_and_preserves_symlink_target() {
        let guard = temp_dir("delete_nested");
        let root = &guard.0;

        let nested = root.join("deep/sub");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("data.txt"), b"x").unwrap();

        assert!(delete_entry(&root.join("deep")).await.is_ok());
        assert!(!root.join("deep").exists());

        #[cfg(unix)]
        {
            let target = root.join("target_dir");
            std::fs::create_dir(&target).unwrap();
            std::fs::write(target.join("keep.txt"), b"keep").unwrap();
            let link = root.join("sym");
            std::os::unix::fs::symlink(&target, &link).unwrap();

            assert!(delete_entry(&link).await.is_ok());
            assert!(link.symlink_metadata().is_err());
            assert!(target.join("keep.txt").is_file());
        }
    }
}
