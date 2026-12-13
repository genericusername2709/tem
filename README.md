# tem

A fast, keyboard-driven terminal file explorer written in Rust with `ratatui` and `tokio`.

## Features

- **Async directory loading & live watching**: Streams large directories in batches and reacts to file creation, deletion, and rename events via `notify`.
- **Incremental fuzzy & extension search**: Filter live with case-insensitive substring matching, Jaro-Winkler fuzzy matching, extension/dotfile queries (e.g. `.rs`, `.git`), multi-term `AND` queries, and persistent search history.
- **Directory history & selection memory**: Browser-style Back (`[`) and Forward (`]`) history plus per-directory selection restoration when navigating.
- **Directories-first sorting**: Always groups directories first, with case-insensitive `Name`, descending `Size`, and newest-first `Modified` sort modes (`s`).
- **Inline file operations**: Rename (`r`), create files or nested directories (`n`, trailing `/` for directories), and delete with confirmation (`d` / `Delete`).
- **System integration**: Open files with the OS default handler (`Right` / `Enter`), launch executables and Linux `.desktop` entries, execute CLI programs in a new detached terminal (`e`), pick an application with the `gio`-powered **Open With** dialog (`o`), and open a detached terminal in the current directory (`t`).
- **Rich bottom metadata bar**: Displays file size (or `Dir`), local last-modified time, and last-opened (`accessed`) time when idle, or active search/input prompts and status errors.

## Requirements

- Rust toolchain supporting **Edition 2024** (`rustc` + `cargo`).
- **Linux optional tools**: `gio` (and `gtk-launch` fallback) for the **Open With** (`o`) application picker and launching `.desktop` files.

## Building & Running

```bash
# Build release binary
cargo build --release

# Run directly with Cargo
cargo run -- [OPTIONS]
```

Or run the compiled binary directly:

```bash
./target/release/tem --path ~/projects
```

## CLI Options

| Flag | Short | Default | Description |
| :--- | :--- | :--- | :--- |
| `--path <PATH>` | `-p` | Current working directory | Directory to start `tem` in (resolved via canonicalization; if a file path is given, starts in its parent directory). |
| `--term <TERM>` | `-t` | `$TERMINAL` / auto-detected | Terminal emulator command used when opening a terminal (`t`) or executing a file in a terminal (`e`). Supports custom arguments (e.g. `"wezterm start --always-new-process"`). |
| `--verbosity <LEVEL>` | `-v` | `warn` | Log verbosity for `app.log`: `off` (`o`), `error` (`e`), `warn` (`w`), `info` (`i`), `debug` (`d`). |
| `--help` | `-h` | — | Print CLI help. |

### Log File Location

When `--verbosity` is not `off`, logs are appended to:

- `$XDG_STATE_HOME/tem/app.log` (or local data directory fallback `$XDG_DATA_HOME/tem/app.log`, or `./tem/app.log`).

## Keybindings

### Normal Mode

| Key | Action |
| :--- | :--- |
| `↑` / `k` | Move selection up |
| `↓` / `j` | Move selection down |
| `PageUp` / `PageDown` | Move selection up / down by 15 items |
| `Home` / `g` | Jump to first visible entry |
| `End` / `G` | Jump to last visible entry |
| `→` / `Enter` | Enter directory, run executable / `.desktop`, or open file |
| `←` | Move to parent directory |
| `[` / `]` | Navigate directory history Back / Forward |
| `/` | Open live search bar |
| `s` | Cycle sort mode (`Name` → `Size` → `Modified`) |
| `h` | Toggle hidden files |
| `n` | Create file or directory (`dir/` creates a directory; `a/b.txt` creates parent dirs) |
| `r` | Rename selected entry |
| `d` / `Delete` | Open delete confirmation dialog |
| `o` | Open **Open With** application picker (Linux via `gio`) |
| `t` | Open current directory in a new detached terminal window |
| `e` | Execute selected executable file in a new detached terminal window |
| `F5` / `R` | Reload current directory (preserving selection) |
| `?` | Open keybindings help dialog |
| `Esc` | Clear active search filter, or quit if no filter is active |
| `q` / `Ctrl+c` | Quit |

### Search Mode (`/`)

| Key | Action |
| :--- | :--- |
| Any character / `Backspace` | Edit query and filter immediately |
| `↑` / `↓` | Browse previous / next committed search queries (preserves current draft) |
| `Enter` | Commit query to history and return to Normal mode (keeps filter active) |
| `Esc` / `Ctrl+c` | Clear search filter and return to Normal mode |

### Rename (`r`) & Create (`n`) Input Modes

| Key | Action |
| :--- | :--- |
| Any character | Insert at cursor |
| `←` / `→` / `Home` / `End` | Move cursor |
| `Backspace` / `Delete` | Delete character before / at cursor |
| `Ctrl+u` | Clear from cursor to start of input |
| `Ctrl+w` | Delete word backward from cursor |
| `Enter` | Confirm rename or create |
| `Esc` / `Ctrl+c` | Cancel without modifying disk |

### Modal Dialogs (`Open With`, `Confirm Delete`, `Help`)

| Key | Action |
| :--- | :--- |
| `↑` / `k`, `↓` / `j` | Move selection / scroll |
| `Enter` / `→` | Confirm selection (`→` applies in **Open With**; `Enter` confirms in **Confirm Delete** where `Cancel` is default) |
| `Esc` / `q` / `Ctrl+c` | Close dialog (`?` also closes Help) |

## Search Query Syntax

Search is case-insensitive and splits on whitespace so **every** term must match (`AND` semantics):

- **Substring & fuzzy**: `config` matches `my_config.toml` by substring; terms of 3+ characters also fuzzy-match against the stem or `_`/`-`/`.`/` `-delimited tokens via Jaro-Winkler (`>= 0.75`). Short 1–2 character terms require an exact substring match.
- **Extensions & dotfiles**: Terms starting with `.` match extension prefixes **or** dotfile prefixes:
  - `.rs` matches `main.rs`
  - `.git` matches `.git` and `.gitignore`
  - `.` matches any filename containing a dot
- **Combined example**: `user sett .rs` matches `user_profile_settings.rs`.

## Development

Run tests and lints with:

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

See [DEVELOPMENT.md](DEVELOPMENT.md) for the codebase structure, module responsibilities, and internal invariants.
