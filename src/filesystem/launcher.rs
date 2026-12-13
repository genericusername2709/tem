#[cfg(target_os = "linux")]
use std::collections::HashMap;
use std::collections::HashSet;
#[cfg(any(target_os = "linux", test))]
use std::io::BufRead;
#[cfg(test)]
use std::io::Cursor;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::{Mutex, OnceLock};

use log::{error, info, warn};

use super::FileInfo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWithApp {
    pub desktop_id: String,
    pub display_name: String,
    pub desktop_path: Option<PathBuf>,
    pub is_default: bool,
}

pub fn launch_file(file_info: &FileInfo, current_dir: &Path) -> Result<(), String> {
    let path = current_dir.join(&file_info.name);
    if cfg!(target_os = "linux") && file_info.extension().is_some_and(|ext| ext == "desktop") {
        let mut cmd = Command::new("gio"); // to allow running any .desktop file
        cmd.arg("launch")
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .current_dir(current_dir);
        execute_cmd(&path, cmd)
    } else if file_info.is_executable {
        let mut cmd = Command::new(&path);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .current_dir(current_dir);
        execute_cmd(&path, cmd)
    } else {
        tokio::task::spawn_blocking(move || {
            if let Err(e) = open::that_detached(&path) {
                error!(
                    "Error occurred when trying to open file: {}, {}",
                    path.display(),
                    e
                );
            }
        });
        Ok(())
    }
}

pub fn execute_in_terminal(
    file_info: &FileInfo,
    current_dir: &Path,
    preferred_term: Option<&str>,
) -> Result<(), String> {
    let path = current_dir.join(&file_info.name);
    if file_info.is_dir || !file_info.is_executable {
        return Err(format!("{} is not an executable file", path.display()));
    }
    launch_terminal(current_dir, preferred_term, Some(&path))
}

pub fn open_terminal(dir: &Path, preferred_term: Option<&str>) -> Result<(), String> {
    launch_terminal(dir, preferred_term, None)
}

fn launch_terminal(
    dir: &Path,
    preferred_term: Option<&str>,
    exec_path: Option<&Path>,
) -> Result<(), String> {
    if let Some(spec) = preferred_term.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(cmd) = build_terminal_command(spec, dir, exec_path) else {
            return Err("Invalid terminal command".to_string());
        };
        return spawn_detached(cmd).map_err(|e| {
            error!("Failed to open terminal '{spec}': {e}");
            format!("Failed to open terminal '{spec}': {e}")
        });
    }

    let candidates: Vec<String> = get_terminals_spec_list();

    for spec in &candidates {
        let Some(cmd) = build_terminal_command(spec, dir, exec_path) else {
            continue;
        };
        match spawn_detached(cmd) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                info!("Failed to launch terminal candidate '{spec}': '{e}'");
                continue;
            }
            Err(e) => {
                warn!("Failed to launch terminal candidate '{spec}': {e}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.arg("-a")
            .arg("Terminal")
            .arg(exec_path.unwrap_or(dir))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Err(e) = spawn_detached(cmd) {
            warn!("Failed to launch Terminal.app via open: {e}");
        } else {
            return Ok(());
        }
    }

    Err("No supported terminal emulator found (set $TERMINAL or --term)".to_string())
}

fn get_terminals_spec_list() -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(env_term) = std::env::var("TERMINAL") {
        let trimmed = env_term.trim();
        if !trimmed.is_empty() {
            candidates.push(trimmed.to_string());
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for term in [
            "x-terminal-emulator",
            "ghostty",
            "kitty",
            "alacritty",
            "wezterm",
            "foot",
            "konsole",
            "gnome-terminal",
            "xfce4-terminal",
            "tilix",
            "terminator",
            "urxvt",
            "xterm",
        ] {
            candidates.push(term.to_string());
        }
    }

    #[cfg(windows)]
    {
        for term in ["wt", "pwsh", "powershell", "cmd"] {
            candidates.push(term.to_string());
        }
    }

    candidates
}

fn build_terminal_command(spec: &str, dir: &Path, exec_path: Option<&Path>) -> Option<Command> {
    let mut parts = spec.split_whitespace();
    let program = parts.next()?;
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir(dir);

    let extra_args: Vec<&str> = parts.collect();
    let bin_name = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program);

    if !extra_args.is_empty() {
        cmd.args(&extra_args);
    } else {
        match bin_name {
            "wezterm" => {
                cmd.args(["start", "--cwd"]).arg(dir);
            }
            "gnome-terminal" | "xfce4-terminal" | "tilix" | "alacritty" => {
                cmd.arg("--working-directory").arg(dir);
            }
            "konsole" => {
                cmd.arg("--workdir").arg(dir);
            }
            "kitty" => {
                cmd.arg("--directory").arg(dir);
            }
            "wt" | "wt.exe" => {
                cmd.arg("-d").arg(dir);
            }
            _ => {}
        }
    }

    if let Some(target) = exec_path {
        if matches!(extra_args.last().copied(), Some("-e" | "-x" | "--")) {
            cmd.arg(target);
        } else {
            match bin_name {
                "wezterm" | "gnome-terminal" | "kitty" | "foot" => {
                    cmd.arg("--").arg(target);
                }
                "xfce4-terminal" | "terminator" => {
                    cmd.arg("-x").arg(target);
                }
                "wt" | "wt.exe" => {
                    cmd.arg(target);
                }
                "cmd" | "cmd.exe" => {
                    cmd.arg("/C").arg(target);
                }
                "pwsh" | "pwsh.exe" | "powershell" | "powershell.exe" => {
                    let escaped = target.to_string_lossy().replace('\'', "''");
                    cmd.arg("-Command").arg(format!("& '{escaped}'"));
                }
                _ => {
                    cmd.arg("-e").arg(target);
                }
            }
        }
    }

    Some(cmd)
}

fn execute_cmd(path: &Path, cmd: Command) -> Result<(), String> {
    spawn_detached(cmd).map_err(|e| {
        error!(
            "Failed to execute process {} with error: {}",
            path.display(),
            e
        );
        format!("Failed to launch '{}': {e}", path.display())
    })
}

fn spawn_detached(mut cmd: Command) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }

    tokio::process::Command::from(cmd).spawn().map(|_| ())
}

pub async fn list_apps_for_file(path: &Path) -> Result<Vec<OpenWithApp>, String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        Err("Open-with app picker is currently supported on Linux via gio".to_string())
    }

    #[cfg(target_os = "linux")]
    {
        let path_buf = path.to_path_buf();
        tokio::task::spawn_blocking(move || list_apps_for_file_sync(&path_buf))
            .await
            .map_err(|e| format!("Failed to query applications: {e}"))?
    }
}

#[cfg(target_os = "linux")]
fn list_apps_for_file_sync(path: &Path) -> Result<Vec<OpenWithApp>, String> {
    let info_out = match Command::new("gio")
        .env("LC_ALL", "C.UTF-8")
        .args(["info", "-a", "standard::content-type"])
        .arg(path)
        .output()
    {
        Ok(out) => Some(out),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err("gio command not found".to_string());
        }
        Err(e) => {
            warn!("Failed to run gio info for {}: {e}", path.display());
            None
        }
    };

    let mime = info_out
        .as_ref()
        .filter(|out| out.status.success())
        .and_then(|out| parse_gio_content_type(&String::from_utf8_lossy(&out.stdout)))
        .or_else(|| {
            mime_guess2::from_path(path)
                .first()
                .map(|m| m.essence_str().to_string())
        })
        .ok_or_else(|| "Could not determine file MIME type".to_string())?;

    let mime_out = Command::new("gio")
        .env("LC_ALL", "C.UTF-8")
        .args(["mime", &mime])
        .output()
        .map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                "gio command not found".to_string()
            } else {
                format!("Failed to query apps for '{mime}': {e}")
            }
        })?;

    if !mime_out.status.success() {
        return Err(format!("No registered applications found for '{mime}'"));
    }

    let entries = parse_gio_mime_apps(&String::from_utf8_lossy(&mime_out.stdout));
    if entries.is_empty() {
        return Err(format!("No registered applications found for '{mime}'"));
    }

    let apps = entries
        .into_iter()
        .map(|(desktop_id, is_default)| {
            let (desktop_path, display_name) = resolve_desktop_entry_cached(&desktop_id);
            OpenWithApp {
                desktop_id,
                display_name,
                desktop_path,
                is_default,
            }
        })
        .collect();

    Ok(apps)
}

pub fn launch_with_app(
    app: &OpenWithApp,
    target_path: &Path,
    current_dir: &Path,
) -> Result<(), String> {
    let mut cmd = if let Some(desktop_path) = &app.desktop_path {
        let mut c = Command::new("gio");
        c.arg("launch").arg(desktop_path).arg(target_path);
        c
    } else {
        let mut c = Command::new("gtk-launch");
        c.arg(&app.desktop_id).arg(target_path);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir(current_dir);

    spawn_detached(cmd).map_err(|e| {
        error!("Failed to launch '{}': {e}", app.display_name);
        format!("Failed to launch '{}': {e}", app.display_name)
    })
}

#[cfg(any(target_os = "linux", test))]
fn parse_gio_content_type(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("standard::content-type:") {
            let mime = rest.trim();
            if !mime.is_empty() {
                return Some(mime.to_string());
            }
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn parse_gio_mime_apps(stdout: &str) -> Vec<(String, bool)> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();

    for line in stdout.lines() {
        let is_indented = line.starts_with('\t') || line.starts_with(' ');
        if is_indented {
            let id = line.trim();
            if id.ends_with(".desktop") && seen.insert(id.to_string()) {
                apps.push((id.to_string(), false));
            }
        } else if let Some((_, value)) = line.split_once(':') {
            let id = value.trim();
            if id.ends_with(".desktop") && seen.insert(id.to_string()) {
                apps.push((id.to_string(), true));
            }
        }
    }

    apps
}

#[cfg(any(target_os = "linux", test))]
fn parse_desktop_entry_name_from_reader<R: BufRead>(mut reader: R) -> Option<String> {
    let mut in_desktop_entry = false;
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_desktop_entry = trimmed == "[Desktop Entry]";
            continue;
        }
        if in_desktop_entry && let Some(name) = trimmed.strip_prefix("Name=") {
            let name = name.trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
fn parse_desktop_entry_name(contents: &str) -> Option<String> {
    parse_desktop_entry_name_from_reader(Cursor::new(contents))
}

#[cfg(target_os = "linux")]
type DesktopEntryCache = Mutex<HashMap<String, (Option<PathBuf>, String)>>;

#[cfg(target_os = "linux")]
static DESKTOP_ENTRY_CACHE: OnceLock<DesktopEntryCache> = OnceLock::new();

#[cfg(target_os = "linux")]
fn resolve_desktop_entry_cached(desktop_id: &str) -> (Option<PathBuf>, String) {
    let cache = DESKTOP_ENTRY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_path, cached_name)) = guard.get(desktop_id)
            && cached_path.as_ref().is_none_or(|p| p.exists())
        {
            return (cached_path.clone(), cached_name.clone());
        }
    }

    let desktop_path = resolve_desktop_entry(desktop_id);
    let display_name = desktop_path
        .as_ref()
        .and_then(|p| std::fs::File::open(p).ok())
        .map(std::io::BufReader::new)
        .and_then(parse_desktop_entry_name_from_reader)
        .unwrap_or_else(|| {
            desktop_id
                .strip_suffix(".desktop")
                .unwrap_or(desktop_id)
                .to_string()
        });

    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(
        desktop_id.to_string(),
        (desktop_path.clone(), display_name.clone()),
    );
    (desktop_path, display_name)
}

#[cfg(target_os = "linux")]
fn resolve_desktop_entry(desktop_id: &str) -> Option<PathBuf> {
    let mut app_dirs = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::data_local_dir)
    {
        app_dirs.push(data_home.join("applications"));
    }

    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    for base in data_dirs.split(':').filter(|s| !s.is_empty()) {
        app_dirs.push(PathBuf::from(base).join("applications"));
    }

    app_dirs
        .into_iter()
        .map(|dir| dir.join(desktop_id))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn args_vec(cmd: &Command) -> Vec<&OsStr> {
        cmd.get_args().collect()
    }

    #[test]
    fn build_terminal_command_configures_known_and_custom_terminals() {
        let dir = Path::new("/tmp/workspace");

        assert!(build_terminal_command("", dir, None).is_none());
        assert!(build_terminal_command("   \t ", dir, None).is_none());

        let gnome = build_terminal_command("gnome-terminal", dir, None).unwrap();
        assert_eq!(gnome.get_program(), OsStr::new("gnome-terminal"));
        assert_eq!(gnome.get_current_dir(), Some(dir));
        assert_eq!(
            args_vec(&gnome),
            vec![OsStr::new("--working-directory"), dir.as_os_str()]
        );

        let konsole = build_terminal_command("/usr/bin/konsole", dir, None).unwrap();
        assert_eq!(konsole.get_program(), OsStr::new("/usr/bin/konsole"));
        assert_eq!(
            args_vec(&konsole),
            vec![OsStr::new("--workdir"), dir.as_os_str()]
        );

        let wezterm = build_terminal_command("wezterm", dir, None).unwrap();
        assert_eq!(
            args_vec(&wezterm),
            vec![OsStr::new("start"), OsStr::new("--cwd"), dir.as_os_str()]
        );

        let kitty = build_terminal_command("kitty", dir, None).unwrap();
        assert_eq!(
            args_vec(&kitty),
            vec![OsStr::new("--directory"), dir.as_os_str()]
        );

        let alacritty = build_terminal_command("alacritty", dir, None).unwrap();
        assert_eq!(
            args_vec(&alacritty),
            vec![OsStr::new("--working-directory"), dir.as_os_str()]
        );

        let xterm = build_terminal_command("xterm", dir, None).unwrap();
        assert_eq!(xterm.get_program(), OsStr::new("xterm"));
        assert_eq!(xterm.get_current_dir(), Some(dir));
        assert!(args_vec(&xterm).is_empty());

        let custom =
            build_terminal_command("wezterm start --always-new-process", dir, None).unwrap();
        assert_eq!(custom.get_program(), OsStr::new("wezterm"));
        assert_eq!(custom.get_current_dir(), Some(dir));
        assert_eq!(
            args_vec(&custom),
            vec![OsStr::new("start"), OsStr::new("--always-new-process")]
        );
    }

    #[test]
    fn build_terminal_command_appends_exec_args_for_known_and_custom_terminals() {
        let dir = Path::new("/tmp/workspace");
        let exe = Path::new("/tmp/workspace/run.sh");

        let wezterm = build_terminal_command("wezterm", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&wezterm),
            vec![
                OsStr::new("start"),
                OsStr::new("--cwd"),
                dir.as_os_str(),
                OsStr::new("--"),
                exe.as_os_str(),
            ]
        );

        let gnome = build_terminal_command("gnome-terminal", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&gnome),
            vec![
                OsStr::new("--working-directory"),
                dir.as_os_str(),
                OsStr::new("--"),
                exe.as_os_str(),
            ]
        );

        let kitty = build_terminal_command("kitty", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&kitty),
            vec![
                OsStr::new("--directory"),
                dir.as_os_str(),
                OsStr::new("--"),
                exe.as_os_str(),
            ]
        );

        let foot = build_terminal_command("foot", dir, Some(exe)).unwrap();
        assert_eq!(args_vec(&foot), vec![OsStr::new("--"), exe.as_os_str()]);

        let xfce = build_terminal_command("xfce4-terminal", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&xfce),
            vec![
                OsStr::new("--working-directory"),
                dir.as_os_str(),
                OsStr::new("-x"),
                exe.as_os_str(),
            ]
        );

        let terminator = build_terminal_command("terminator", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&terminator),
            vec![OsStr::new("-x"), exe.as_os_str()]
        );

        let alacritty = build_terminal_command("alacritty", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&alacritty),
            vec![
                OsStr::new("--working-directory"),
                dir.as_os_str(),
                OsStr::new("-e"),
                exe.as_os_str(),
            ]
        );

        let konsole = build_terminal_command("/usr/bin/konsole", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&konsole),
            vec![
                OsStr::new("--workdir"),
                dir.as_os_str(),
                OsStr::new("-e"),
                exe.as_os_str(),
            ]
        );

        for term in ["ghostty", "xterm"] {
            let cmd = build_terminal_command(term, dir, Some(exe)).unwrap();
            assert_eq!(args_vec(&cmd), vec![OsStr::new("-e"), exe.as_os_str()]);
        }

        let wt = build_terminal_command("wt", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&wt),
            vec![OsStr::new("-d"), dir.as_os_str(), exe.as_os_str()]
        );

        let cmd_exe = build_terminal_command("cmd", dir, Some(exe)).unwrap();
        assert_eq!(args_vec(&cmd_exe), vec![OsStr::new("/C"), exe.as_os_str()]);

        let pwsh = build_terminal_command("pwsh", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&pwsh),
            vec![
                OsStr::new("-Command"),
                OsStr::new("& '/tmp/workspace/run.sh'"),
            ]
        );

        let custom_no_sep =
            build_terminal_command("wezterm start --always-new-process", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&custom_no_sep),
            vec![
                OsStr::new("start"),
                OsStr::new("--always-new-process"),
                OsStr::new("--"),
                exe.as_os_str(),
            ]
        );

        let custom_with_sep = build_terminal_command("alacritty -e", dir, Some(exe)).unwrap();
        assert_eq!(
            args_vec(&custom_with_sep),
            vec![OsStr::new("-e"), exe.as_os_str()]
        );
    }

    #[tokio::test]
    async fn execute_in_terminal_rejects_non_executable_and_surfaces_term_error() {
        use std::ffi::OsString;

        let dir = Path::new(".");
        let dir_entry = FileInfo {
            name: OsString::from("some_dir"),
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_executable: true,
            size: None,
            modified: None,
            accessed: None,
        };
        let err = execute_in_terminal(&dir_entry, dir, None).unwrap_err();
        assert!(err.contains("is not an executable file"));

        let regular_file = FileInfo {
            name: OsString::from("notes.txt"),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_executable: false,
            size: None,
            modified: None,
            accessed: None,
        };
        let err = execute_in_terminal(&regular_file, dir, None).unwrap_err();
        assert!(err.contains("is not an executable file"));

        let exe_file = FileInfo {
            name: OsString::from("run.sh"),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_executable: true,
            size: None,
            modified: None,
            accessed: None,
        };
        let err = execute_in_terminal(
            &exe_file,
            dir,
            Some("definitely_nonexistent_terminal_xyz_12345"),
        )
        .unwrap_err();
        assert!(err.contains("Failed to open terminal"));
    }

    #[tokio::test]
    async fn open_terminal_returns_error_for_nonexistent_preferred_term() {
        let res = open_terminal(
            Path::new("."),
            Some("definitely_nonexistent_terminal_xyz_12345"),
        );
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn launch_file_returns_error_for_nonexistent_executable() {
        use std::ffi::OsString;

        let file = FileInfo {
            name: OsString::from("definitely_missing_bin"),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_executable: true,
            size: None,
            modified: None,
            accessed: None,
        };
        let res = launch_file(&file, Path::new("/nonexistent_dir_xyz"));
        assert!(res.is_err());
    }

    #[test]
    fn parse_gio_content_type_extracts_mime_type() {
        let sample = "\
uri: file:///tmp/Cargo.toml
local path: /tmp/Cargo.toml
attributes:
  standard::content-type: application/toml
";
        assert_eq!(
            parse_gio_content_type(sample).as_deref(),
            Some("application/toml")
        );
        assert_eq!(parse_gio_content_type("attributes:\n"), None);
    }

    #[test]
    fn parse_gio_mime_apps_parses_default_registered_and_deduplicates() {
        let sample = "\
Default application for “text/plain”: nvim.desktop
Registered applications:
\tnvim.desktop
\torg.kde.kwrite.desktop
Recommended applications:
\tnvim.desktop
\torg.kde.kwrite.desktop
\tcode.desktop
";
        assert_eq!(
            parse_gio_mime_apps(sample),
            vec![
                ("nvim.desktop".to_string(), true),
                ("org.kde.kwrite.desktop".to_string(), false),
                ("code.desktop".to_string(), false),
            ]
        );
        assert!(
            parse_gio_mime_apps("No default applications for 'application/octet-stream'")
                .is_empty()
        );
    }

    #[test]
    fn parse_desktop_entry_name_reads_only_desktop_entry_section() {
        let sample = "\
# comment
[Desktop Action NewWindow]
Name=Open New Window

[Desktop Entry]
Type=Application
Name=Neovim
Name[fr]=Neovim FR
Exec=nvim %F
";
        assert_eq!(parse_desktop_entry_name(sample).as_deref(), Some("Neovim"));
    }

    #[test]
    fn parse_desktop_entry_name_from_reader_stops_early() {
        use std::io::{BufReader, Read};

        struct CountingRead<'a> {
            data: &'a [u8],
            pos: usize,
            bytes_read: usize,
        }

        impl<'a> Read for CountingRead<'a> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let remaining = &self.data[self.pos..];
                let n = remaining.len().min(buf.len());
                buf[..n].copy_from_slice(&remaining[..n]);
                self.pos += n;
                self.bytes_read += n;
                Ok(n)
            }
        }

        let mut sample = String::from(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Neovim\n\
             Exec=nvim %F\n",
        );
        for i in 0..100 {
            sample.push_str(&format!("X-Trailing-{i}=value\n"));
        }

        let mut counting = CountingRead {
            data: sample.as_bytes(),
            pos: 0,
            bytes_read: 0,
        };
        let name = {
            let reader = BufReader::with_capacity(16, &mut counting);
            parse_desktop_entry_name_from_reader(reader)
        };

        assert_eq!(name.as_deref(), Some("Neovim"));
        assert!(
            counting.bytes_read < 128,
            "expected early stop, but read {} of {} bytes",
            counting.bytes_read,
            sample.len()
        );
    }
}
