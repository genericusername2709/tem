use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use tokio::sync::mpsc::Sender;

use crate::text_input::TextInput;

use super::action::Action;
use super::{App, AppEvent, AppInputComponent, AppMode};

pub(super) fn resolve_normal_key(keycode: KeyCode, modifiers: KeyModifiers) -> Option<Action> {
    if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        && matches!(keycode, KeyCode::Char(_))
    {
        return None;
    }

    match keycode {
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Esc => Some(Action::ClearSearchOrQuit),
        KeyCode::Up | KeyCode::Char('k') => Some(Action::SelectPrev),
        KeyCode::Down | KeyCode::Char('j') => Some(Action::SelectNext),
        KeyCode::PageDown => Some(Action::SelectPageDown),
        KeyCode::PageUp => Some(Action::SelectPageUp),
        KeyCode::Home | KeyCode::Char('g') => Some(Action::SelectFirst),
        KeyCode::End | KeyCode::Char('G') => Some(Action::SelectLast),
        KeyCode::Right | KeyCode::Enter => Some(Action::OpenSelected),
        KeyCode::Left => Some(Action::MoveToParent),
        KeyCode::Char('h') => Some(Action::ToggleHidden),
        KeyCode::Char('s') => Some(Action::CycleSortMode),
        KeyCode::Char('[') => Some(Action::NavigateBack),
        KeyCode::Char(']') => Some(Action::NavigateForward),
        KeyCode::Char('/') => Some(Action::OpenSearch),
        KeyCode::Char('r') => Some(Action::StartRename),
        KeyCode::Char('n') => Some(Action::StartCreateFile),
        KeyCode::Char('d') | KeyCode::Delete => Some(Action::PromptDelete),
        KeyCode::F(5) | KeyCode::Char('R') => Some(Action::ReloadDir),
        KeyCode::Char('?') => Some(Action::OpenHelp),
        KeyCode::Char('t') => Some(Action::OpenTerminal),
        KeyCode::Char('o') => Some(Action::OpenWith),
        KeyCode::Char('e') => Some(Action::ExecuteInTerminal),
        _ => None,
    }
}

impl App {
    pub(super) fn help_dialog_lines() -> Vec<String> {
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
            "  e             Execute file in a terminal",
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

    pub(super) async fn handle_input_event(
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

    fn handle_key_event_normal_mode(
        &mut self,
        keycode: KeyCode,
        modifiers: KeyModifiers,
        app_event_sender: Sender<AppEvent>,
    ) -> bool {
        if let Some(action) = resolve_normal_key(keycode, modifiers) {
            return self.execute_action(action, app_event_sender);
        }

        // TODO: Try and match key presses inside plugins
        false
    }
}
