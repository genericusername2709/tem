use std::ffi::OsString;
use std::path::PathBuf;

use clap::Parser;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use tokio::sync::mpsc;

use crate::cli::Cli;
use crate::filesystem::{FileInfo, OpenWithApp};
use crate::renderer::{DialogList, InputBarState, RenderContext};
use crate::text_input::TextInput;

use super::action::Action;
use super::input::resolve_normal_key;
use super::{App, AppEvent, AppInputComponent, AppMode};

fn press(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn press_with(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

#[test]
fn resolve_normal_key_maps_bindings_and_ignores_modified_chars() {
    assert_eq!(
        resolve_normal_key(KeyCode::Char('q'), KeyModifiers::NONE),
        Some(Action::Quit)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Esc, KeyModifiers::NONE),
        Some(Action::ClearSearchOrQuit)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Up, KeyModifiers::NONE),
        Some(Action::SelectPrev)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('k'), KeyModifiers::NONE),
        Some(Action::SelectPrev)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Down, KeyModifiers::NONE),
        Some(Action::SelectNext)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('j'), KeyModifiers::NONE),
        Some(Action::SelectNext)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('d'), KeyModifiers::NONE),
        Some(Action::PromptDelete)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Delete, KeyModifiers::NONE),
        Some(Action::PromptDelete)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::F(5), KeyModifiers::NONE),
        Some(Action::ReloadDir)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('R'), KeyModifiers::SHIFT),
        Some(Action::ReloadDir)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('['), KeyModifiers::NONE),
        Some(Action::NavigateBack)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char(']'), KeyModifiers::NONE),
        Some(Action::NavigateForward)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('o'), KeyModifiers::NONE),
        Some(Action::OpenWith)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('t'), KeyModifiers::NONE),
        Some(Action::OpenTerminal)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('e'), KeyModifiers::NONE),
        Some(Action::ExecuteInTerminal)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('?'), KeyModifiers::SHIFT),
        Some(Action::OpenHelp)
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('q'), KeyModifiers::CONTROL),
        None
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('n'), KeyModifiers::ALT),
        None
    );
    assert_eq!(
        resolve_normal_key(KeyCode::Char('z'), KeyModifiers::NONE),
        None
    );
}

#[tokio::test]
async fn execute_action_drives_app_state_directly() {
    let cli = Cli::parse_from(["tem"]);
    let mut app = App::new(&cli);
    let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

    let dir = app.file_system.get_current_dir().clone();
    app.file_system.handle_batch_load(
        dir,
        vec![
            FileInfo {
                name: OsString::from(".hidden"),
                is_dir: false,
                is_symlink: false,
                is_hidden: true,
                is_executable: false,
                size: None,
                modified: None,
                accessed: None,
            },
            FileInfo {
                name: OsString::from("a.txt"),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: false,
                size: None,
                modified: None,
                accessed: None,
            },
            FileInfo {
                name: OsString::from("b.txt"),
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

    assert_eq!(app.file_system.selected_visible_index(), Some(0));
    assert!(app.execute_action(Action::SelectNext, tx.clone()));
    assert_eq!(app.file_system.selected_visible_index(), Some(1));

    assert_eq!(app.file_system.visible_file_count(), 2);
    assert!(app.execute_action(Action::ToggleHidden, tx.clone()));
    assert_eq!(app.file_system.visible_file_count(), 3);

    assert!(app.execute_action(Action::OpenSearch, tx.clone()));
    assert_eq!(app.mode, AppMode::Input(AppInputComponent::SearchBar));

    assert!(app.execute_action(Action::OpenHelp, tx.clone()));
    assert!(matches!(
        app.mode,
        AppMode::Input(AppInputComponent::HelpDialog { selected: 0, .. })
    ));

    assert!(!app.execute_action(Action::Quit, tx));
    assert_eq!(app.mode, AppMode::Quit);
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
async fn key_e_surfaces_error_for_non_executable_or_missing_terminal() {
    let cli = Cli::parse_from(["tem", "--term", "definitely_nonexistent_terminal_xyz_12345"]);
    let mut app = App::new(&cli);
    let (tx, _rx) = mpsc::channel(App::MPSC_BUFFER_SIZE);

    // No selection is a no-op
    assert!(!app.handle_input_event(&press(KeyCode::Char('e')), tx.clone()).await);
    assert!(app.status_message.is_none());

    let dir = app.file_system.get_current_dir().clone();
    app.file_system.handle_batch_load(
        dir,
        vec![
            FileInfo {
                name: OsString::from("a_notes.txt"),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: false,
                size: None,
                modified: None,
                accessed: None,
            },
            FileInfo {
                name: OsString::from("b_script.sh"),
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_executable: true,
                size: None,
                modified: None,
                accessed: None,
            },
        ],
    );

    // Non-executable file surfaces validation error
    assert!(app.handle_input_event(&press(KeyCode::Char('e')), tx.clone()).await);
    assert_eq!(app.mode, AppMode::Normal);
    assert!(
        app.status_message
            .as_deref()
            .is_some_and(|m| m.contains("is not an executable file"))
    );

    // Move to executable file -> fails with missing terminal error
    assert!(app.handle_input_event(&press(KeyCode::Char('j')), tx.clone()).await);
    assert!(app.handle_input_event(&press(KeyCode::Char('e')), tx).await);
    assert_eq!(app.mode, AppMode::Normal);
    assert!(
        app.status_message
            .as_deref()
            .is_some_and(|m| m.contains("Failed to open terminal"))
    );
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

    // CreateFile ignores unused Ctrl/Alt/Char, handles Ctrl+w/Ctrl+u, and cancels on Ctrl+c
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
