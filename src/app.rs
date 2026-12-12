use std::path::PathBuf;

use futures::StreamExt;
use log::error;
use tokio::sync::{mpsc, mpsc::Sender};

use crossterm::event::{Event, EventStream, KeyCode, KeyEventKind, KeyModifiers};

use crate::cli::Cli;
use crate::filesystem::{FileInfo, FileSystem, OpenWithApp, list_apps_for_file};
use crate::input::TextInput;
use crate::renderer::{DialogList, InputBarState, RenderContext, Renderer};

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

    fn help_dialog_lines() -> Vec<String> {
        [
            "Normal Mode:",
            "  ↑/k, ↓/j      Move selection up / down",
            "  PgUp / PgDn   Move selection by page",
            "  Home/g, End/G Jump to first / last entry",
            "  → / Enter     Open directory or file",
            "  ←             Go to parent directory",
            "  [ / ]         History back / forward",
            "  /             Search / filter files",
            "  s             Cycle sort (Name/Size/Modified)",
            "  h             Toggle hidden files",
            "  n / r         Create entry / Rename selected",
            "  d / Delete    Delete selected entry",
            "  o / t         Open with app / Open terminal",
            "  F5 / R        Reload current directory",
            "  ?             Show this help",
            "  q / Esc       Clear search or quit",
            "Input & Dialog Modes:",
            "  Search        Enter commit, Esc cancel, ↑/↓ hist",
            "  Rename/Create Enter confirm, Esc cancel, Ctrl+u/w",
            "  Dialogs       ↑/↓/j/k select, Enter ok, Esc/q exit",
        ]
        .into_iter()
        .map(str::to_string)
        .collect()
    }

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

    async fn handle_input_event(
        &mut self,
        event: &Event,
        app_event_sender: Sender<AppEvent>,
    ) -> bool {
        if let Event::Key(key_event) = event {
            if key_event.kind == KeyEventKind::Release {
                return false;
            }
            let keycode = key_event.code;
            let modifiers = key_event.modifiers;
            let cleared_status = self.status_message.take().is_some();

            if modifiers.contains(KeyModifiers::CONTROL) && keycode == KeyCode::Char('c') {
                if matches!(self.mode, AppMode::Input(_)) {
                    let was_search =
                        matches!(self.mode, AppMode::Input(AppInputComponent::SearchBar));
                    self.mode = AppMode::Normal;
                    if was_search {
                        self.file_system.search_clear();
                    }
                    return true;
                }
                self.mode = AppMode::Quit;
                return false;
            }

            let handled = if matches!(self.mode, AppMode::Input(_)) {
                self.handle_key_event_input_mode(keycode, modifiers).await
            } else {
                self.handle_key_event_normal_mode(keycode, modifiers, app_event_sender)
                    .await
            };
            return handled || cleared_status;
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

    fn handle_text_input_key(
        input: &mut TextInput,
        keycode: KeyCode,
        modifiers: KeyModifiers,
    ) -> bool {
        if modifiers.contains(KeyModifiers::CONTROL) && !modifiers.contains(KeyModifiers::ALT) {
            return match keycode {
                KeyCode::Char('u') => input.clear_to_start(),
                KeyCode::Char('w') => input.delete_word_back(),
                _ => false,
            };
        }
        if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && matches!(keycode, KeyCode::Char(_))
        {
            return false;
        }
        match keycode {
            KeyCode::Char(c) => {
                input.insert(c);
                true
            }
            KeyCode::Backspace => input.backspace(),
            KeyCode::Delete => input.delete(),
            KeyCode::Left => input.move_left(),
            KeyCode::Right => input.move_right(),
            KeyCode::Home => input.move_home(),
            KeyCode::End => input.move_end(),
            _ => false,
        }
    }

    async fn handle_key_event_input_mode(
        &mut self,
        keycode: KeyCode,
        modifiers: KeyModifiers,
    ) -> bool {
        let AppMode::Input(component) = &mut self.mode else {
            return false;
        };

        match component {
            AppInputComponent::SearchBar => {
                if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && matches!(keycode, KeyCode::Char(_))
                {
                    return false;
                }
                match keycode {
                    KeyCode::Esc => {
                        self.mode = AppMode::Normal;
                        self.file_system.search_clear();
                        true
                    }

                    KeyCode::Enter => {
                        self.mode = AppMode::Normal;
                        self.file_system.search_commit();
                        true
                    }

                    KeyCode::Backspace => self.file_system.search_pop_char(),

                    KeyCode::Up => self.file_system.search_history_prev(),

                    KeyCode::Down => self.file_system.search_history_next(),

                    KeyCode::Char(c) => self.file_system.search_push_char(c),

                    _ => false,
                }
            }

            AppInputComponent::Rename { input, .. } => match keycode {
                KeyCode::Esc => {
                    self.mode = AppMode::Normal;
                    true
                }

                KeyCode::Enter => {
                    if let AppMode::Input(AppInputComponent::Rename {
                        original_path,
                        input,
                    }) = std::mem::replace(&mut self.mode, AppMode::Normal)
                        && let Err(msg) = self
                            .file_system
                            .rename_entry(&original_path, input.as_str())
                            .await
                    {
                        self.status_message = Some(msg);
                    }
                    true
                }

                _ => Self::handle_text_input_key(input, keycode, modifiers),
            },

            AppInputComponent::CreateFile { input } => match keycode {
                KeyCode::Esc => {
                    self.mode = AppMode::Normal;
                    true
                }

                KeyCode::Enter => {
                    if let AppMode::Input(AppInputComponent::CreateFile { input }) =
                        std::mem::replace(&mut self.mode, AppMode::Normal)
                        && let Err(msg) = self.file_system.create_entry(input.as_str()).await
                    {
                        self.status_message = Some(msg);
                    }
                    true
                }

                _ => Self::handle_text_input_key(input, keycode, modifiers),
            },

            AppInputComponent::OpenWithDialog { apps, selected, .. } => {
                if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && matches!(keycode, KeyCode::Char(_))
                {
                    return false;
                }
                match keycode {
                    KeyCode::Up | KeyCode::Char('k') => {
                        if apps.is_empty() {
                            return false;
                        }
                        *selected = (*selected + apps.len() - 1) % apps.len();
                        true
                    }

                    KeyCode::Down | KeyCode::Char('j') => {
                        if apps.is_empty() {
                            return false;
                        }
                        *selected = (*selected + 1) % apps.len();
                        true
                    }

                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.mode = AppMode::Normal;
                        true
                    }

                    KeyCode::Enter | KeyCode::Right => {
                        if let AppMode::Input(AppInputComponent::OpenWithDialog {
                            target_path,
                            apps,
                            selected,
                            ..
                        }) = std::mem::replace(&mut self.mode, AppMode::Normal)
                            && let Some(app) = apps.get(selected)
                            && let Err(msg) = self.file_system.open_with_app(app, &target_path)
                        {
                            self.status_message = Some(msg);
                        }
                        true
                    }

                    _ => false,
                }
            }

            AppInputComponent::ConfirmDelete {
                labels, selected, ..
            } => {
                if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && matches!(keycode, KeyCode::Char(_))
                {
                    return false;
                }
                match keycode {
                    KeyCode::Up | KeyCode::Char('k') => {
                        if labels.is_empty() {
                            return false;
                        }
                        *selected = (*selected + labels.len() - 1) % labels.len();
                        true
                    }

                    KeyCode::Down | KeyCode::Char('j') => {
                        if labels.is_empty() {
                            return false;
                        }
                        *selected = (*selected + 1) % labels.len();
                        true
                    }

                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.mode = AppMode::Normal;
                        true
                    }

                    KeyCode::Enter => {
                        if let AppMode::Input(AppInputComponent::ConfirmDelete {
                            target_path,
                            selected,
                            ..
                        }) = std::mem::replace(&mut self.mode, AppMode::Normal)
                            && selected == 1
                            && let Err(msg) = self.file_system.delete_entry(&target_path).await
                        {
                            self.status_message = Some(msg);
                        }
                        true
                    }

                    _ => false,
                }
            }

            AppInputComponent::HelpDialog { lines, selected } => {
                if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && matches!(keycode, KeyCode::Char(_))
                {
                    return false;
                }
                match keycode {
                    KeyCode::Up | KeyCode::Char('k') => {
                        if lines.is_empty() {
                            return false;
                        }
                        let prev = *selected;
                        *selected = selected.saturating_sub(1);
                        *selected != prev
                    }

                    KeyCode::Down | KeyCode::Char('j') => {
                        if lines.is_empty() {
                            return false;
                        }
                        let prev = *selected;
                        *selected = (*selected + 1).min(lines.len() - 1);
                        *selected != prev
                    }

                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::Enter => {
                        self.mode = AppMode::Normal;
                        true
                    }

                    _ => false,
                }
            }
        }
    }

    async fn handle_key_event_normal_mode(
        &mut self,
        keycode: KeyCode,
        modifiers: KeyModifiers,
        app_event_sender: Sender<AppEvent>,
    ) -> bool {
        if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && matches!(keycode, KeyCode::Char(_))
        {
            return false;
        }
        match keycode {
            KeyCode::Char('q') => {
                self.mode = AppMode::Quit;
                return false;
            }

            KeyCode::Esc => {
                if self.file_system.search_clear() {
                    return true;
                }
                self.mode = AppMode::Quit;
                return false;
            }

            KeyCode::Up | KeyCode::Char('k') => {
                return self.file_system.select_prev();
            }

            KeyCode::Down | KeyCode::Char('j') => {
                return self.file_system.select_next();
            }

            KeyCode::PageDown => {
                return self.file_system.select_page_down(15);
            }

            KeyCode::PageUp => {
                return self.file_system.select_page_up(15);
            }

            KeyCode::Home | KeyCode::Char('g') => {
                return self.file_system.select_first();
            }

            KeyCode::End | KeyCode::Char('G') => {
                return self.file_system.select_last();
            }

            KeyCode::Right | KeyCode::Enter => match self.file_system.open_selected(app_event_sender)
            {
                Ok(changed) => return changed,
                Err(msg) => {
                    self.status_message = Some(msg);
                    return true;
                }
            },

            KeyCode::Left => {
                return self.file_system.move_out_of_dir(app_event_sender);
            }

            KeyCode::Char('h') => {
                self.file_system.toggle_show_hidden();
                return true;
            }

            KeyCode::Char('s') => {
                return self.file_system.cycle_sort_mode();
            }

            KeyCode::Char('[') => match self.file_system.navigate_back(app_event_sender) {
                Ok(changed) => return changed,
                Err(msg) => {
                    self.status_message = Some(msg);
                    return true;
                }
            },

            KeyCode::Char(']') => match self.file_system.navigate_forward(app_event_sender) {
                Ok(changed) => return changed,
                Err(msg) => {
                    self.status_message = Some(msg);
                    return true;
                }
            },

            KeyCode::Char('/') => {
                self.mode = AppMode::Input(AppInputComponent::SearchBar);
                return true;
            }

            KeyCode::Char('r') => {
                if let Some(selected) = self.file_system.get_selected_path() {
                    if let Some(name) = selected.file_name().and_then(|n| n.to_str()) {
                        let input = TextInput::new(name);
                        self.mode = AppMode::Input(AppInputComponent::Rename {
                            original_path: selected,
                            input,
                        });
                    } else {
                        self.status_message = Some("Cannot rename non-UTF-8 filename".to_string());
                    }
                    return true;
                }
            }

            KeyCode::Char('n') => {
                self.mode = AppMode::Input(AppInputComponent::CreateFile {
                    input: TextInput::empty(),
                });
                return true;
            }

            KeyCode::Char('d') | KeyCode::Delete => {
                if let Some(target_path) = self.file_system.get_selected_path() {
                    let name = target_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| target_path.display().to_string());
                    self.mode = AppMode::Input(AppInputComponent::ConfirmDelete {
                        target_path,
                        title: format!("Delete '{name}'?"),
                        labels: vec!["Cancel".to_string(), "Delete".to_string()],
                        selected: 0,
                    });
                    return true;
                }
            }

            KeyCode::F(5) | KeyCode::Char('R') => {
                self.file_system.reload_current_dir(app_event_sender);
                return true;
            }

            KeyCode::Char('?') => {
                self.mode = AppMode::Input(AppInputComponent::HelpDialog {
                    lines: Self::help_dialog_lines(),
                    selected: 0,
                });
                return true;
            }

            KeyCode::Char('t') => {
                if let Err(msg) = self.file_system.open_in_terminal() {
                    self.status_message = Some(msg);
                    return true;
                }
                return false;
            }

            KeyCode::Char('o') => {
                if let Some(selected_path) = self.file_system.get_selected_path() {
                    let dir = self.file_system.get_current_dir().clone();
                    tokio::spawn(async move {
                        let result = list_apps_for_file(&selected_path).await;
                        let _ = app_event_sender
                            .send(AppEvent::OpenWithAppsLoaded {
                                dir,
                                target_path: selected_path,
                                result,
                            })
                            .await;
                    });
                }
                return false;
            }

            // TODO: Try and match key presses inside plugins
            _ => {}
        }
        false
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use crossterm::event::KeyEvent;
    use std::ffi::OsString;

    fn press(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn press_with(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    #[tokio::test]
    async fn search_bar_key_flow_and_history() {
        let cli = Cli::parse_from(["tem"]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        let dir = app.file_system.get_current_dir().clone();
        app.file_system.handle_batch_load(
            dir,
            vec![
                FileInfo {
                    name: OsString::from("alpha.rs"),
                    is_dir: false,
                    is_symlink: false,
                    is_hidden: false,
                    is_executable: false,
                    size: None,
                    modified: None,
                    accessed: None,
                },
                FileInfo {
                    name: OsString::from("beta.txt"),
                    is_dir: false,
                    is_symlink: false,
                    is_hidden: false,
                    is_executable: false,
                    size: None,
                    modified: None,
                    accessed: None,
                },
            ],
        );

        // Open search bar with `/`
        assert!(
            app.handle_input_event(&press(KeyCode::Char('/')), tx.clone())
                .await
        );
        assert_eq!(app.mode, AppMode::Input(AppInputComponent::SearchBar));

        // Type "alpha" + Enter commits search and returns to Normal mode with filter active
        for ch in "alpha".chars() {
            assert!(
                app.handle_input_event(&press(KeyCode::Char(ch)), tx.clone())
                    .await
            );
        }
        assert_eq!(app.file_system.get_current_search_string(), "alpha");
        assert_eq!(app.file_system.visible_file_count(), 1);
        assert!(
            app.handle_input_event(&press(KeyCode::Enter), tx.clone())
                .await
        );
        assert_eq!(app.mode, AppMode::Normal);
        assert_eq!(app.file_system.get_current_search_string(), "alpha");

        // Esc in Normal mode clears active search without quitting
        assert!(
            app.handle_input_event(&press(KeyCode::Esc), tx.clone())
                .await
        );
        assert_eq!(app.mode, AppMode::Normal);
        assert_eq!(app.file_system.get_current_search_string(), "");
        assert_eq!(app.file_system.visible_file_count(), 2);

        // Re-open search bar, press Up to recall "alpha", Down to restore empty draft
        assert!(
            app.handle_input_event(&press(KeyCode::Char('/')), tx.clone())
                .await
        );
        assert!(
            app.handle_input_event(&press(KeyCode::Up), tx.clone())
                .await
        );
        assert_eq!(app.file_system.get_current_search_string(), "alpha");
        assert!(
            app.handle_input_event(&press(KeyCode::Down), tx.clone())
                .await
        );
        assert_eq!(app.file_system.get_current_search_string(), "");

        // Esc in input mode cancels and returns to Normal
        assert!(
            app.handle_input_event(&press(KeyCode::Up), tx.clone())
                .await
        );
        assert!(
            app.handle_input_event(&press(KeyCode::Esc), tx.clone())
                .await
        );
        assert_eq!(app.mode, AppMode::Normal);
        assert_eq!(app.file_system.get_current_search_string(), "");

        // Esc in Normal mode with empty search quits
        assert!(!app.handle_input_event(&press(KeyCode::Esc), tx).await);
        assert_eq!(app.mode, AppMode::Quit);
    }

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn rename_and_create_key_flows_and_render_context() {
        let dir = std::env::temp_dir().join(format!("tem_app_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        let _guard = TempDirGuard(canonical.clone());

        let cli = Cli::parse_from(["tem", "--path", canonical.to_str().unwrap()]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        // `n` enters CreateFile mode and RenderContext reflects it
        assert!(
            app.handle_input_event(&press(KeyCode::Char('n')), tx.clone())
                .await
        );
        for ch in "hello.txt".chars() {
            assert!(
                app.handle_input_event(&press(KeyCode::Char(ch)), tx.clone())
                    .await
            );
        }
        assert_eq!(
            App::build_render_context(&app.mode, app.status_message.as_deref()),
            RenderContext {
                input_bar: InputBarState::CreateFile {
                    buffer: "hello.txt",
                    cursor: "hello.txt".len(),
                },
                dialog: None,
                status_message: None,
            }
        );
        assert!(
            app.handle_input_event(&press(KeyCode::Enter), tx.clone())
                .await
        );
        assert_eq!(app.mode, AppMode::Normal);
        assert!(canonical.join("hello.txt").is_file());
        assert_eq!(
            app.file_system.get_selected_path(),
            Some(canonical.join("hello.txt"))
        );

        // `n` with trailing `/` creates a directory
        assert!(
            app.handle_input_event(&press(KeyCode::Char('n')), tx.clone())
                .await
        );
        for ch in "sub/".chars() {
            assert!(
                app.handle_input_event(&press(KeyCode::Char(ch)), tx.clone())
                    .await
            );
        }
        assert!(
            app.handle_input_event(&press(KeyCode::Enter), tx.clone())
                .await
        );
        assert!(canonical.join("sub").is_dir());

        // Select `hello.txt` and press `r` -> pre-fills buffer -> edit with cursor keys and Enter renames
        assert!(
            app.handle_input_event(&press(KeyCode::Up), tx.clone())
                .await
        );
        assert!(
            app.handle_input_event(&press(KeyCode::Char('r')), tx.clone())
                .await
        );
        assert_eq!(
            App::build_render_context(&app.mode, app.status_message.as_deref()),
            RenderContext {
                input_bar: InputBarState::Rename {
                    buffer: "hello.txt",
                    cursor: "hello.txt".len(),
                },
                dialog: None,
                status_message: None,
            }
        );
        // Move Home, Delete "hello", insert "world" -> "world.txt"
        assert!(
            app.handle_input_event(&press(KeyCode::Home), tx.clone())
                .await
        );
        for _ in 0.."hello".len() {
            assert!(
                app.handle_input_event(&press(KeyCode::Delete), tx.clone())
                    .await
            );
        }
        for ch in "world".chars() {
            assert!(
                app.handle_input_event(&press(KeyCode::Char(ch)), tx.clone())
                    .await
            );
        }
        assert_eq!(
            App::build_render_context(&app.mode, app.status_message.as_deref()),
            RenderContext {
                input_bar: InputBarState::Rename {
                    buffer: "world.txt",
                    cursor: "world".len(),
                },
                dialog: None,
                status_message: None,
            }
        );
        // End + Ctrl+u clears all, then type "renamed.txt"
        assert!(
            app.handle_input_event(&press(KeyCode::End), tx.clone())
                .await
        );
        assert!(
            app.handle_input_event(
                &press_with(KeyCode::Char('u'), KeyModifiers::CONTROL),
                tx.clone()
            )
            .await
        );
        for ch in "renamed.txt".chars() {
            assert!(
                app.handle_input_event(&press(KeyCode::Char(ch)), tx.clone())
                    .await
            );
        }
        assert!(
            app.handle_input_event(&press(KeyCode::Enter), tx.clone())
                .await
        );
        assert!(!canonical.join("hello.txt").exists());
        assert!(canonical.join("renamed.txt").is_file());

        // Duplicate `n` sets status_message, and next keypress clears it
        assert!(
            app.handle_input_event(&press(KeyCode::Char('n')), tx.clone())
                .await
        );
        for ch in "renamed.txt".chars() {
            assert!(
                app.handle_input_event(&press(KeyCode::Char(ch)), tx.clone())
                    .await
            );
        }
        assert!(
            app.handle_input_event(&press(KeyCode::Enter), tx.clone())
                .await
        );
        assert!(app.status_message.is_some());
        assert!(
            app.handle_input_event(&press(KeyCode::Down), tx.clone())
                .await
        );
        assert!(app.status_message.is_none());

        // Esc in Rename and CreateFile cancels cleanly without modifying disk
        assert!(
            app.handle_input_event(&press(KeyCode::Char('r')), tx.clone())
                .await
        );
        assert!(
            app.handle_input_event(&press(KeyCode::Char('x')), tx.clone())
                .await
        );
        assert!(
            app.handle_input_event(&press(KeyCode::Esc), tx.clone())
                .await
        );
        assert_eq!(app.mode, AppMode::Normal);
        assert!(!canonical.join("renamed.txtx").exists());

        assert!(
            app.handle_input_event(&press(KeyCode::Char('n')), tx.clone())
                .await
        );
        assert!(
            app.handle_input_event(&press(KeyCode::Char('y')), tx.clone())
                .await
        );
        assert!(app.handle_input_event(&press(KeyCode::Esc), tx).await);
        assert_eq!(app.mode, AppMode::Normal);
        assert!(!canonical.join("y").exists());
    }

    #[tokio::test]
    async fn history_bracket_keys_navigate_back_and_forward() {
        let dir = std::env::temp_dir().join(format!("tem_history_app_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        let _guard = TempDirGuard(canonical.clone());

        let cli = Cli::parse_from(["tem", "--path", canonical.to_str().unwrap()]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        // Create `sub/` and enter it with Right
        assert!(
            app.handle_input_event(&press(KeyCode::Char('n')), tx.clone())
                .await
        );
        for ch in "sub/".chars() {
            assert!(
                app.handle_input_event(&press(KeyCode::Char(ch)), tx.clone())
                    .await
            );
        }
        assert!(
            app.handle_input_event(&press(KeyCode::Enter), tx.clone())
                .await
        );
        assert!(
            app.handle_input_event(&press(KeyCode::Right), tx.clone())
                .await
        );
        assert_eq!(app.file_system.get_current_dir(), &canonical.join("sub"));

        // `[` returns to root
        assert!(
            app.handle_input_event(&press(KeyCode::Char('[')), tx.clone())
                .await
        );
        assert_eq!(app.file_system.get_current_dir(), &canonical);

        // `]` goes forward to `sub/`
        assert!(
            app.handle_input_event(&press(KeyCode::Char(']')), tx.clone())
                .await
        );
        assert_eq!(app.file_system.get_current_dir(), &canonical.join("sub"));

        // `[` back to root, delete `sub/`, then `]` reports missing directory via status_message
        assert!(
            app.handle_input_event(&press(KeyCode::Char('[')), tx.clone())
                .await
        );
        std::fs::remove_dir_all(canonical.join("sub")).unwrap();
        assert!(app.handle_input_event(&press(KeyCode::Char(']')), tx).await);
        assert_eq!(app.file_system.get_current_dir(), &canonical);
        assert!(app.status_message.is_some());
    }

    #[tokio::test]
    async fn key_t_surfaces_error_status_when_terminal_fails() {
        let cli = Cli::parse_from(["tem", "--term", "definitely_nonexistent_terminal_xyz_12345"]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        assert!(app.handle_input_event(&press(KeyCode::Char('t')), tx).await);
        assert_eq!(app.mode, AppMode::Normal);
        assert!(app.status_message.is_some());
    }

    #[tokio::test]
    async fn open_with_dialog_navigation_cancel_and_render_context() {
        let cli = Cli::parse_from(["tem"]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        let apps = vec![
            OpenWithApp {
                desktop_id: "nvim.desktop".to_string(),
                display_name: "Neovim".to_string(),
                desktop_path: None,
                is_default: true,
            },
            OpenWithApp {
                desktop_id: "code.desktop".to_string(),
                display_name: "VS Code".to_string(),
                desktop_path: None,
                is_default: false,
            },
        ];
        let labels = vec![
            "Neovim (default) [nvim.desktop]".to_string(),
            "VS Code [code.desktop]".to_string(),
        ];

        app.mode = AppMode::Input(AppInputComponent::OpenWithDialog {
            target_path: PathBuf::from("Cargo.toml"),
            apps,
            labels: labels.clone(),
            selected: 0,
        });

        assert_eq!(
            App::build_render_context(&app.mode, app.status_message.as_deref()),
            RenderContext {
                input_bar: InputBarState::None,
                dialog: Some(DialogList {
                    title: "Open With",
                    items: &labels,
                    selected: 0,
                    footer: "↑/↓ Select • Enter Open • Esc Cancel",
                }),
                status_message: None,
            }
        );

        // Down / j advances, wraps back to 0, Up / k wraps backward to 1
        assert!(
            app.handle_input_event(&press(KeyCode::Down), tx.clone())
                .await
        );
        assert!(matches!(
            app.mode,
            AppMode::Input(AppInputComponent::OpenWithDialog { selected: 1, .. })
        ));
        assert!(
            app.handle_input_event(&press(KeyCode::Char('j')), tx.clone())
                .await
        );
        assert!(matches!(
            app.mode,
            AppMode::Input(AppInputComponent::OpenWithDialog { selected: 0, .. })
        ));
        assert!(
            app.handle_input_event(&press(KeyCode::Char('k')), tx.clone())
                .await
        );
        assert!(matches!(
            app.mode,
            AppMode::Input(AppInputComponent::OpenWithDialog { selected: 1, .. })
        ));

        // Esc closes dialog back to Normal mode
        assert!(app.handle_input_event(&press(KeyCode::Esc), tx).await);
        assert_eq!(app.mode, AppMode::Normal);
    }

    #[tokio::test]
    async fn ctrl_c_and_modifier_keys_behave_correctly() {
        let cli = Cli::parse_from(["tem"]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        let dir = app.file_system.get_current_dir().clone();
        app.file_system.handle_batch_load(
            dir,
            vec![FileInfo {
                name: OsString::from("only.txt"),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: false,
                size: None,
                modified: None,
                accessed: None,
            }],
        );

        // No-op Up/Down on single item returns false (avoids unnecessary redraw)
        assert!(!app.handle_input_event(&press(KeyCode::Down), tx.clone()).await);
        assert!(!app.handle_input_event(&press(KeyCode::Up), tx.clone()).await);

        // Ctrl/Alt + letter in Normal mode are ignored
        assert!(
            !app.handle_input_event(
                &press_with(KeyCode::Char('q'), KeyModifiers::CONTROL),
                tx.clone()
            )
            .await
        );
        assert_eq!(app.mode, AppMode::Normal);
        assert!(
            !app.handle_input_event(
                &press_with(KeyCode::Char('n'), KeyModifiers::ALT),
                tx.clone()
            )
            .await
        );
        assert_eq!(app.mode, AppMode::Normal);

        // SearchBar ignores Ctrl/Alt+Char, accepts Shift+Char, and Ctrl+c clears & cancels
        assert!(
            app.handle_input_event(&press(KeyCode::Char('/')), tx.clone())
                .await
        );
        assert!(
            !app.handle_input_event(
                &press_with(KeyCode::Char('a'), KeyModifiers::CONTROL),
                tx.clone()
            )
            .await
        );
        assert!(
            !app.handle_input_event(
                &press_with(KeyCode::Char('u'), KeyModifiers::CONTROL),
                tx.clone()
            )
            .await
        );
        assert!(
            !app.handle_input_event(
                &press_with(KeyCode::Char('b'), KeyModifiers::ALT),
                tx.clone()
            )
            .await
        );
        assert_eq!(app.file_system.get_current_search_string(), "");
        assert!(
            app.handle_input_event(
                &press_with(KeyCode::Char('O'), KeyModifiers::SHIFT),
                tx.clone()
            )
            .await
        );
        assert_eq!(app.file_system.get_current_search_string(), "O");

        assert!(
            app.handle_input_event(
                &press_with(KeyCode::Char('c'), KeyModifiers::CONTROL),
                tx.clone()
            )
            .await
        );
        assert_eq!(app.mode, AppMode::Normal);
        assert_eq!(app.file_system.get_current_search_string(), "");

        // CreateFile ignores unused Ctrl/Alt+Char, handles Ctrl+w/Ctrl+u, and cancels on Ctrl+c
        assert!(
            app.handle_input_event(&press(KeyCode::Char('n')), tx.clone())
                .await
        );
        assert!(
            !app.handle_input_event(
                &press_with(KeyCode::Char('x'), KeyModifiers::CONTROL),
                tx.clone()
            )
            .await
        );
        assert!(
            !app.handle_input_event(
                &press_with(KeyCode::Char('y'), KeyModifiers::ALT),
                tx.clone()
            )
            .await
        );
        assert_eq!(
            app.mode,
            AppMode::Input(AppInputComponent::CreateFile {
                input: TextInput::empty(),
            })
        );
        for ch in "foo bar".chars() {
            assert!(
                app.handle_input_event(&press(KeyCode::Char(ch)), tx.clone())
                    .await
            );
        }
        assert!(
            app.handle_input_event(
                &press_with(KeyCode::Char('w'), KeyModifiers::CONTROL),
                tx.clone()
            )
            .await
        );
        assert_eq!(
            app.mode,
            AppMode::Input(AppInputComponent::CreateFile {
                input: TextInput::new("foo "),
            })
        );
        assert!(
            app.handle_input_event(
                &press_with(KeyCode::Char('c'), KeyModifiers::CONTROL),
                tx.clone()
            )
            .await
        );
        assert_eq!(app.mode, AppMode::Normal);

        // Ctrl+c in Normal mode sets AppMode::Quit and returns false
        assert!(
            !app.handle_input_event(&press_with(KeyCode::Char('c'), KeyModifiers::CONTROL), tx)
                .await
        );
        assert_eq!(app.mode, AppMode::Quit);
    }

    #[tokio::test]
    async fn open_file_surfaces_launch_error_in_status_message() {
        let cli = Cli::parse_from(["tem"]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        let dir = app.file_system.get_current_dir().clone();
        app.file_system.handle_batch_load(
            dir,
            vec![FileInfo {
                name: OsString::from("definitely_nonexistent_exec_xyz"),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: true,
                size: None,
                modified: None,
                accessed: None,
            }],
        );

        assert!(app.handle_input_event(&press(KeyCode::Enter), tx).await);
        assert!(app.status_message.is_some());
    }

    #[tokio::test]
    async fn open_with_apps_loaded_opens_dialog_or_errors_and_discards_stale_results() {
        let cli = Cli::parse_from(["tem"]);
        let mut app = App::new(&cli);
        let dir = app.file_system.get_current_dir().clone();
        let target_path = dir.join("note.txt");

        app.file_system.handle_batch_load(
            dir.clone(),
            vec![FileInfo {
                name: OsString::from("note.txt"),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: false,
                size: None,
                modified: None,
                accessed: None,
            }],
        );

        let sample_apps = vec![OpenWithApp {
            desktop_id: "nvim.desktop".to_string(),
            display_name: "Neovim".to_string(),
            desktop_path: None,
            is_default: true,
        }];

        // Stale directory result is discarded
        assert!(
            !app.handle_app_event(AppEvent::OpenWithAppsLoaded {
                dir: dir.join("other_dir"),
                target_path: target_path.clone(),
                result: Ok(sample_apps.clone()),
            })
            .await
        );
        assert_eq!(app.mode, AppMode::Normal);
        assert!(app.status_message.is_none());

        // Result arriving while in Input mode is discarded
        app.mode = AppMode::Input(AppInputComponent::SearchBar);
        assert!(
            !app.handle_app_event(AppEvent::OpenWithAppsLoaded {
                dir: dir.clone(),
                target_path: target_path.clone(),
                result: Ok(sample_apps.clone()),
            })
            .await
        );
        assert_eq!(app.mode, AppMode::Input(AppInputComponent::SearchBar));
        assert!(app.status_message.is_none());

        // Matching directory + Normal mode opens OpenWithDialog on Ok
        app.mode = AppMode::Normal;
        assert!(
            app.handle_app_event(AppEvent::OpenWithAppsLoaded {
                dir: dir.clone(),
                target_path: target_path.clone(),
                result: Ok(sample_apps),
            })
            .await
        );
        assert!(matches!(
            app.mode,
            AppMode::Input(AppInputComponent::OpenWithDialog {
                target_path: ref p,
                ref labels,
                selected: 0,
                ..
            }) if p == &target_path && labels == &vec!["Neovim (default) [nvim.desktop]".to_string()]
        ));

        // Matching directory + Normal mode sets status_message on Err
        app.mode = AppMode::Normal;
        assert!(
            app.handle_app_event(AppEvent::OpenWithAppsLoaded {
                dir: dir.clone(),
                target_path: target_path.clone(),
                result: Err("gio failed".to_string()),
            })
            .await
        );
        assert_eq!(app.mode, AppMode::Normal);
        assert_eq!(app.status_message.as_deref(), Some("gio failed"));

        // Pressing `o` in Normal mode does not block and dispatches OpenWithAppsLoaded via channel
        app.status_message = None;
        let (tx, mut rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);
        assert!(!app.handle_input_event(&press(KeyCode::Char('o')), tx).await);
        assert_eq!(app.mode, AppMode::Normal);

        let ev = rx.recv().await.expect("expected OpenWithAppsLoaded event");
        match ev {
            AppEvent::OpenWithAppsLoaded {
                dir: ev_dir,
                target_path: ev_target,
                ..
            } => {
                assert_eq!(ev_dir, dir);
                assert_eq!(ev_target, target_path);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn sort_mode_navigation_and_reload_key_flows() {
        let dir = std::env::temp_dir().join(format!("tem_ux_nav_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        let _guard = TempDirGuard(canonical.clone());

        let cli = Cli::parse_from(["tem", "--path", canonical.to_str().unwrap()]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        let files: Vec<FileInfo> = (0..20)
            .map(|i| FileInfo {
                name: OsString::from(format!("f_{i:02}.txt")),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: false,
                size: Some((20 - i) as u64 * 10),
                modified: None,
                accessed: None,
            })
            .collect();
        app.file_system.handle_batch_load(canonical.clone(), files);
        assert_eq!(app.file_system.selected_visible_index(), Some(0));

        // j / k / PageDown / PageUp / g / G (with SHIFT) / Home / End
        assert!(app.handle_input_event(&press(KeyCode::Char('j')), tx.clone()).await);
        assert_eq!(app.file_system.selected_visible_index(), Some(1));
        assert!(app.handle_input_event(&press(KeyCode::Char('k')), tx.clone()).await);
        assert_eq!(app.file_system.selected_visible_index(), Some(0));
        assert!(app.handle_input_event(&press(KeyCode::PageDown), tx.clone()).await);
        assert_eq!(app.file_system.selected_visible_index(), Some(15));
        assert!(app.handle_input_event(&press(KeyCode::PageUp), tx.clone()).await);
        assert_eq!(app.file_system.selected_visible_index(), Some(0));
        assert!(
            app.handle_input_event(&press_with(KeyCode::Char('G'), KeyModifiers::SHIFT), tx.clone())
                .await
        );
        assert_eq!(app.file_system.selected_visible_index(), Some(19));
        assert!(app.handle_input_event(&press(KeyCode::Char('g')), tx.clone()).await);
        assert_eq!(app.file_system.selected_visible_index(), Some(0));
        assert!(app.handle_input_event(&press(KeyCode::End), tx.clone()).await);
        assert_eq!(app.file_system.selected_visible_index(), Some(19));
        assert!(app.handle_input_event(&press(KeyCode::Home), tx.clone()).await);
        assert_eq!(app.file_system.selected_visible_index(), Some(0));

        // `s` cycles SortMode Name -> Size -> Modified -> Name
        assert_eq!(app.file_system.sort_mode(), crate::filesystem::SortMode::Name);
        assert!(app.handle_input_event(&press(KeyCode::Char('s')), tx.clone()).await);
        assert_eq!(app.file_system.sort_mode(), crate::filesystem::SortMode::Size);
        assert!(app.handle_input_event(&press(KeyCode::Char('s')), tx.clone()).await);
        assert_eq!(
            app.file_system.sort_mode(),
            crate::filesystem::SortMode::Modified
        );
        assert!(app.handle_input_event(&press(KeyCode::Char('s')), tx.clone()).await);
        assert_eq!(app.file_system.sort_mode(), crate::filesystem::SortMode::Name);

        // Select `f_05.txt`, press `F5` and `R` (with SHIFT) -> reload preserves pending selection
        assert!(app.handle_input_event(&press(KeyCode::Char('j')), tx.clone()).await);
        let expected_path = app.file_system.get_selected_path();
        assert!(app.handle_input_event(&press(KeyCode::F(5)), tx.clone()).await);
        let batch_items = vec![
            FileInfo {
                name: OsString::from("f_00.txt"),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: false,
                size: None,
                modified: None,
                accessed: None,
            },
            FileInfo {
                name: OsString::from("f_01.txt"),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: false,
                size: None,
                modified: None,
                accessed: None,
            },
        ];
        app.file_system
            .handle_batch_load(canonical.clone(), batch_items.clone());
        assert_eq!(app.file_system.get_selected_path(), expected_path);

        assert!(
            app.handle_input_event(&press_with(KeyCode::Char('R'), KeyModifiers::SHIFT), tx)
                .await
        );
        app.file_system.handle_batch_load(canonical, batch_items);
        assert_eq!(app.file_system.get_selected_path(), expected_path);
    }

    #[tokio::test]
    async fn confirm_delete_and_help_dialog_key_flows() {
        let dir = std::env::temp_dir().join(format!("tem_ux_dialogs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        let _guard = TempDirGuard(canonical.clone());

        let cli = Cli::parse_from(["tem", "--path", canonical.to_str().unwrap()]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        // Nothing selected -> `d` / `Delete` does not open dialog
        assert!(!app.handle_input_event(&press(KeyCode::Char('d')), tx.clone()).await);
        assert!(!app.handle_input_event(&press(KeyCode::Delete), tx.clone()).await);
        assert_eq!(app.mode, AppMode::Normal);

        // Create a file and a directory
        assert!(app.file_system.create_entry("victim.txt").await.is_ok());
        assert!(app.file_system.create_entry("victim_dir/inner.txt").await.is_ok());

        // `d` opens ConfirmDelete defaulting to Cancel (selected: 0)
        assert!(app.handle_input_event(&press(KeyCode::Char('d')), tx.clone()).await);
        assert!(matches!(
            app.mode,
            AppMode::Input(AppInputComponent::ConfirmDelete {
                selected: 0,
                ref title,
                ref labels,
                ..
            }) if title == "Delete 'victim_dir'?"
                && labels == &vec!["Cancel".to_string(), "Delete".to_string()]
        ));

        // Pressing Enter immediately (selected == 0) cancels without deleting
        assert!(app.handle_input_event(&press(KeyCode::Enter), tx.clone()).await);
        assert_eq!(app.mode, AppMode::Normal);
        assert!(canonical.join("victim_dir").is_dir());

        // `Delete` opens ConfirmDelete, `Down` moves to Delete (1), `Enter` deletes directory
        assert!(app.handle_input_event(&press(KeyCode::Delete), tx.clone()).await);
        assert!(app.handle_input_event(&press(KeyCode::Down), tx.clone()).await);
        assert!(matches!(
            app.mode,
            AppMode::Input(AppInputComponent::ConfirmDelete { selected: 1, .. })
        ));
        assert!(app.handle_input_event(&press(KeyCode::Enter), tx.clone()).await);
        assert_eq!(app.mode, AppMode::Normal);
        assert!(!canonical.join("victim_dir").exists());

        // Delete remaining `victim.txt` via `j` toggle
        assert!(app.handle_input_event(&press(KeyCode::Char('d')), tx.clone()).await);
        assert!(app.handle_input_event(&press(KeyCode::Char('j')), tx.clone()).await);
        assert!(app.handle_input_event(&press(KeyCode::Enter), tx.clone()).await);
        assert!(!canonical.join("victim.txt").exists());
        assert_eq!(app.file_system.visible_file_count(), 0);

        // `?` (with SHIFT) opens HelpDialog, `Down`/`j` scrolls, `?` or `Esc` closes
        assert!(
            app.handle_input_event(&press_with(KeyCode::Char('?'), KeyModifiers::SHIFT), tx.clone())
                .await
        );
        assert!(matches!(
            app.mode,
            AppMode::Input(AppInputComponent::HelpDialog { selected: 0, .. })
        ));
        assert!(app.handle_input_event(&press(KeyCode::Down), tx.clone()).await);
        assert!(matches!(
            app.mode,
            AppMode::Input(AppInputComponent::HelpDialog { selected: 1, .. })
        ));
        assert!(app.handle_input_event(&press(KeyCode::Up), tx.clone()).await);
        assert!(matches!(
            app.mode,
            AppMode::Input(AppInputComponent::HelpDialog { selected: 0, .. })
        ));
        assert!(
            app.handle_input_event(&press_with(KeyCode::Char('?'), KeyModifiers::SHIFT), tx.clone())
                .await
        );
        assert_eq!(app.mode, AppMode::Normal);

        // Re-open with `?`, close with `Esc`
        assert!(app.handle_input_event(&press(KeyCode::Char('?')), tx.clone()).await);
        assert!(app.handle_input_event(&press(KeyCode::Esc), tx).await);
        assert_eq!(app.mode, AppMode::Normal);
    }

    #[tokio::test]
    async fn input_event_handles_resize_ignores_release_and_q_quits() {
        let dir = std::env::temp_dir().join(format!("tem_app_events_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        let _guard = TempDirGuard(canonical.clone());

        let cli = Cli::parse_from(["tem", "--path", canonical.to_str().unwrap()]);
        let mut app = App::new(&cli);
        let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

        // Resize triggers redraw
        assert!(
            app.handle_input_event(&Event::Resize(120, 40), tx.clone())
                .await
        );

        // Key Release is ignored
        let mut release_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        release_q.kind = KeyEventKind::Release;
        assert!(
            !app.handle_input_event(&Event::Key(release_q), tx.clone())
                .await
        );
        assert_eq!(app.mode, AppMode::Normal);

        // AppEvent::FilesystemBatchLoad ignores mismatched directory and loads matching directory
        let item = FileInfo {
            name: OsString::from("sample.txt"),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_executable: false,
            size: None,
            modified: None,
            accessed: None,
        };
        assert!(
            !app.handle_app_event(AppEvent::FilesystemBatchLoad {
                dir: PathBuf::from("/tmp/unrelated_dir_xyz"),
                files: vec![item.clone()],
            })
            .await
        );
        assert_eq!(app.file_system.visible_file_count(), 0);

        assert!(
            app.handle_app_event(AppEvent::FilesystemBatchLoad {
                dir: canonical,
                files: vec![item],
            })
            .await
        );
        assert_eq!(app.file_system.visible_file_count(), 1);

        // Pressing `q` transitions to AppMode::Quit without requesting another render
        assert!(!app.handle_input_event(&press(KeyCode::Char('q')), tx).await);
        assert_eq!(app.mode, AppMode::Quit);
    }
}
