# Development & Architecture Guide

This document describes the architecture, module responsibilities, data flow, and internal invariants of `tem`.

## Architecture Overview

`tem` follows a single-owner event-loop architecture driven by [`App::run`](src/app.rs):

1. **Multiplexed Event Loop**: `tokio::select!` listens concurrently to:
   - Terminal input events (`crossterm::event::EventStream`).
   - Background application events (`tokio::sync::mpsc::Receiver<AppEvent>`, buffer size `256`, draining up to `256` queued events per tick before redrawing).
2. **Direct State Mutation vs. `AppEvent`**:
   - Synchronous and async user-initiated actions invoke methods directly on `FileSystem` (returning `bool` to indicate whether a redraw is needed, or `Result<_, String>` to surface errors in `App::status_message`).
   - `AppEvent` is reserved strictly for background producers:
     - `AppEvent::FilesystemBatchLoad` (`fetch_dir_files`)
     - `AppEvent::FilesystemUpdate` (`DirectoryWatcher`)
     - `AppEvent::OpenWithAppsLoaded` (`list_apps_for_file` spawned on `o`)
3. **Unidirectional Rendering**:
   - `App::build_render_context` borrows `&AppMode` and `status_message` into a zero-copy `RenderContext<'a>` (`InputBarState<'a>`, `Option<DialogList<'a>>`, `Option<&'a str>`).
   - `Renderer::render(&FileSystem, &RenderContext)` draws strictly from immutable state plus ratatui widget scroll state (`ListState`).

```mermaid
flowchart TD
    Main["main.rs (CLI + Logger + App)"] --> App["app.rs (AppMode, Event Loop & AppEvent)"]
    App -->|Raw Event| AppInput["app/input.rs (resolve_normal_key & Input Modes)"]
    AppInput -->|Action| AppAction["app/action.rs (Action & execute_action)"]
    AppInput -->|Line editing| TextInput["text_input.rs (TextInput)"]
    AppAction -->|Direct commands| FS["filesystem.rs (FileSystem)"]
    App -->|Borrow state + RenderContext| Renderer["renderer.rs (Renderer / RendererView)"]

    FS --> Search["filesystem/search.rs (SearchState & ParsedQuery)"]
    FS --> History["filesystem/history.rs (DirHistory)"]
    FS --> Ops["filesystem/ops.rs (rename/create/delete)"]
    FS --> Launcher["filesystem/launcher.rs (files, terminals, gio)"]
    FS --> Watcher["filesystem/watcher.rs (DirectoryWatcher)"]

    Watcher -->|AppEvent::FilesystemUpdate| App
    FS -->|spawn_blocking fetch_dir_files -> AppEvent::FilesystemBatchLoad| App
    App -->|tokio::spawn list_apps_for_file -> AppEvent::OpenWithAppsLoaded| App

    Renderer --> List["renderer/list.rs (Viewport-windowed file list)"]
    Renderer --> Dialog["renderer/dialog.rs (Centered modal DialogList)"]
```

## Project Structure

```text
.
├── Cargo.toml
├── README.md
├── DEVELOPMENT.md
└── src/
    ├── main.rs                 # Entry point, CLI parsing, logger init, tokio runtime
    ├── cli.rs                  # Clap CLI flags (-p/--path, -t/--term, -v/--verbosity) & LogVerbosity
    ├── logger.rs               # File logger setup (env_logger -> state/data dir/tem/app.log)
    ├── app.rs                  # AppMode state machine, tokio::select! loop, AppEvent dispatch
    ├── app/
    │   ├── action.rs           # Action enum & single App::execute_action execution path
    │   ├── input.rs            # Input dispatch, pure resolve_normal_key, dialogs & help lines
    │   └── tests.rs            # Unit & integration-style tests for keybindings, actions & events
    ├── text_input.rs           # Reusable UTF-8-safe single-line TextInput with byte cursor
    ├── renderer.rs             # Terminal lifecycle, RenderContext, bottom bar & cursor scrolling
    ├── renderer/
    │   ├── list.rs             # Viewport-windowed file list renderer & MIME/extension icons
    │   └── dialog.rs           # Reusable centered modal DialogList overlay
    ├── filesystem.rs           # FileSystem state, SortMode, visible_indices cache, async scans
    └── filesystem/
        ├── search.rs           # SearchState, bounded history, ParsedQuery fuzzy/extension matcher
        ├── history.rs          # DirHistory (back/forward stacks, bounded last-selected memory)
        ├── ops.rs              # Validated async fs::rename, create_dir_all/create_new, delete
        ├── watcher.rs          # Persistent DirectoryWatcher & notify::Event -> WatchAction mapper
        └── launcher.rs         # Detached executable/.desktop/terminal launch & gio app discovery
```

## Module Responsibilities

### Root Modules

- **`src/main.rs`**: Parses `Cli`, initializes logging synchronously via `logger::initialize_logger`, constructs `App`, and awaits `app.run()`.
- **`src/cli.rs`**: Defines `Cli` (`path`, `term`, `verbosity`) and `LogVerbosity` (`Off`/`o`, `Error`/`e`, `Warn`/`w`, `Info`/`i`, `Debug`/`d`).
- **`src/logger.rs`**: Configures `env_logger` to append to `<state_or_data_dir>/tem/app.log`. Returns early without creating directories or files when `LogVerbosity::Off` is selected, and prints warnings to `stderr` instead of panicking if the log path cannot be opened.
- **`src/text_input.rs`**: Defines `TextInput { buffer: String, cursor: usize }`. All cursor movement (`move_left`, `move_right`, `move_home`, `move_end`) and editing (`insert`, `backspace`, `delete`, `clear_to_start`, `delete_word_back`) operate on UTF-8 character boundaries.

### `src/app/`

`app` separates terminal event decoding from state mutation via an `Event -> Action -> Execute` pipeline, creating clean hook boundaries for future plugin input and filesystem load overrides:

- **`src/app.rs`**:
  - Models mutually exclusive UI states via `AppMode { Normal, Input(AppInputComponent), Quit }`, preventing invalid combinations such as input mode without an active component.
  - `AppInputComponent` covers `SearchBar`, `Rename`, `CreateFile`, `OpenWithDialog`, `ConfirmDelete`, and `HelpDialog`.
  - Runs the `tokio::select!` event loop (`App::run`), builds zero-copy `RenderContext<'a>` (`build_render_context`), and dispatches background events (`App::handle_app_event`, the hook point for future plugin `FilesystemBatchLoad` / `FilesystemUpdate` overrides).
- **`src/app/input.rs`**:
  - Dispatches raw crossterm events (`handle_input_event`), handling `KeyEventKind::Release`, contextual `Ctrl+c` (cancels input/search in input mode, quits in normal mode), and `Resize` (plus TODO hook points for mouse/focus/plugin key matching).
  - Resolves Normal-mode keys purely via `resolve_normal_key(KeyCode, KeyModifiers) -> Option<Action>` (guarding single-letter bindings against `KeyModifiers::CONTROL | KeyModifiers::ALT`), keeping `help_dialog_lines` right alongside the keymap.
  - Handles modal input components (`SearchBar`, `Rename`, `CreateFile`, `OpenWithDialog`, `ConfirmDelete`, `HelpDialog`) and delegates text-line editing to `handle_text_input_key`.
- **`src/app/action.rs`**:
  - Defines the `Action` enum for all Normal-mode commands and implements `App::execute_action`, providing a single execution path shared by built-in keybindings and future plugin triggers.
- **`src/app/tests.rs`**:
  - Tests `resolve_normal_key`, direct `execute_action` execution, key flows across Normal/input/dialog modes, `RenderContext` output, and `AppEvent` handling.

### `src/filesystem/`

- **`src/filesystem.rs`**:
  - Owns `current_dir`, `current_dir_files: Vec<FileInfo>`, `visible_indices: Vec<usize>`, `selected_dir_file: Option<(usize, FileInfo)>`, `show_hidden`, `sort_mode: SortMode`, `SearchState`, `DirHistory`, `DirectoryWatcher`, and `scan_cancel_token: Option<Arc<AtomicBool>>`.
  - `FileInfo` stores only the entry filename (`name: OsString`) plus metadata (`is_dir`, `is_symlink`, `is_hidden`, `is_executable`, `size`, `modified`, `accessed`), avoiding repeated parent path allocations.
  - `inspect_path` performs a single `std::fs::metadata` / `symlink_metadata` pass (with `symlink_metadata` fallback so broken symlinks retain metadata and `is_symlink: true`), extracting Unix executable mode bits (`mode & 0o111`) without extra syscalls.
  - Supports directories-first sorting across `SortMode::{Name, Size, Modified}` (`cmp_entries`), fast selection (`select_first`, `select_last`, `select_page_up`, `select_page_down`), and `reload_current_dir`.
- **`src/filesystem/search.rs`**:
  - `SearchState` manages `query`, a cached `ParsedQuery` (rebuilt only on query edits), bounded `history` (`SEARCH_HISTORY_LIMIT = 255`), history cursor, and `draft`.
  - `ParsedQuery` normalizes and classifies query terms once (`AnyDot`, `Extension`, `Text`), lazily tokenizing filename stems only if a fuzzy `jaro_winkler` check (`>= 0.75`) is needed. Extension terms match both file extensions and dotfile prefixes (`.git` matches `.git` and `.gitignore`).
- **`src/filesystem/history.rs`**:
  - `DirHistory` implements a browser-style two-stack model (`back`, `forward`, each capped at `CURRENT_DIR_HISTORY_LIMIT = 255` with consecutive deduplication), a bounded insertion-ordered `last_selected_by_dir` map, and `pending_selection` for asynchronous selection restoration once directory scan batches arrive.
  - `pop_valid` skips deleted directories automatically and reports an error if no valid directory remains.
- **`src/filesystem/ops.rs`**:
  - `rename_entry`: Rejects empty names, `.`, `..`, path separators, and existing targets (`symlink_metadata`) before renaming inside `spawn_blocking`.
  - `create_entry`: Rejects `.` / `..` segments and absolute/prefix components, creates directories on trailing `/` or files via `OpenOptions::create_new(true)` (creating missing nested parents), and returns the top-level direct child for immediate list insertion.
  - `delete_entry`: Inspects `symlink_metadata` inside `spawn_blocking` so real directories use `remove_dir_all` while files and directory symlinks use `remove_file` (never following symlinks into targets).
- **`src/filesystem/watcher.rs`**:
  - `DirectoryWatcher` reuses a single `notify::RecommendedWatcher` across directory changes via `unwatch` / `watch`, narrowing `EventKindMask` to `CREATE | REMOVE | MODIFY_NAME`.
  - `translate_notify_event` converts `notify::Event` values into `Vec<WatchAction>` (`Load` / `Delete`), safely handling `RenameMode::Both` slice arity.
- **`src/filesystem/launcher.rs`**:
  - `launch_file`: Launches `.desktop` entries via `gio launch`, executables directly, and regular files via fire-and-forget `open::that_detached`.
  - `open_terminal` / `build_terminal_command`: Launches detached terminal windows honoring `--term`, `$TERMINAL`, and platform fallbacks with terminal-specific working-directory flags.
  - `list_apps_for_file` / `launch_with_app`: Discovers MIME types via `gio info -a standard::content-type` (falling back to `mime_guess2`), queries `gio mime`, streams `.desktop` `Name=` headers via `BufReader` (cached in `DESKTOP_ENTRY_CACHE`), and launches via `gio launch` or `gtk-launch`.
  - `spawn_detached`: Uses `setsid()` on Unix and `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` on Windows.

### `src/renderer/`

- **`src/renderer.rs`**:
  - Separates terminal ownership (`Renderer { terminal: Option<DefaultTerminal>, view: RendererView }`) from UI view state, installs a panic hook restoring the terminal, and restores on `Drop`.
  - `RendererView` renders the 3-row vertical layout (`pwd` + `[Sort: ...]`, file list, bottom bar) and overlays `DialogList` when `ctx.dialog` is `Some`.
  - `render_input_line` uses `unicode-width` (`UnicodeWidthStr` / `UnicodeWidthChar`) to align the cursor accurately around wide glyphs and scroll long text horizontally around the cursor.
  - Formats IEC byte sizes (`B`, `KiB`..`PiB`) and local timestamps (`libc::localtime_r` on Unix, UTC calendar math fallback elsewhere).
- **`src/renderer/list.rs`**:
  - Virtualizes rendering via `compute_viewport_offset` and `FileSystem::get_visible_window`, formatting `ListItem`s only for the visible rows and matching file extensions case-insensitively without allocating temporary lowercase strings.
  - Displays `'📁'` (blue) for directories, `'🔗'` (cyan) for non-directory symlinks, `'⚡'` (green) for executables, and MIME/extension icons for regular files.
- **`src/renderer/dialog.rs`**:
  - Renders centered bordered `DialogList` overlays using `Clear` + `List` (with `unicode-width` sizing clamped to the terminal area).

## Key Design Invariants

- **`SortMode` vs. Name Lookup**: `current_dir_files` is kept sorted by `cmp_entries(self.sort_mode, a, b)`. Insertion and batch merging compare via `cmp_entries`, while single-item lookups by filename (update, delete, `select_path`, `reconcile_selection`) locate entries by `name` (since non-`Name` sort modes are not ordered by `name` alone). When an updated item's size or modified time changes under `Size` or `Modified` sort, it is repositioned to preserve sorted order.
- **Incremental `visible_indices` Cache**: `visible_indices` stores sorted indices into `current_dir_files`. Single-file inserts/updates/deletes shift and patch `visible_indices` in place, and selection movement operates in $O(\log V)$ via binary search on `visible_indices`.
- **Stale Async Cancellation**: `load_file_explorer` cancels any prior directory scan via `Arc<AtomicBool>`, `handle_batch_load` discards batches whose `dir` no longer matches `current_dir`, and `OpenWithAppsLoaded` discards results if the directory or `AppMode` changed while `gio` was running.

## Testing & Linting

All unit tests run offline using temporary directories (`TempDirGuard`), `ratatui::backend::TestBackend`, and synthetic `notify` / `crossterm` events:

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```
