use tokio::sync::mpsc::Sender;

use crate::filesystem::list_apps_for_file;
use crate::text_input::TextInput;

use super::{App, AppEvent, AppInputComponent, AppMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Quit,
    ClearSearchOrQuit,
    SelectPrev,
    SelectNext,
    SelectPageUp,
    SelectPageDown,
    SelectFirst,
    SelectLast,
    OpenSelected,
    MoveToParent,
    ToggleHidden,
    CycleSortMode,
    NavigateBack,
    NavigateForward,
    OpenSearch,
    StartRename,
    StartCreateFile,
    PromptDelete,
    ReloadDir,
    OpenHelp,
    OpenTerminal,
    OpenWith,
    ExecuteInTerminal,
}

impl App {
    const PAGE_STEP: usize = 15;

    pub(super) fn execute_action(
        &mut self,
        action: Action,
        app_event_sender: Sender<AppEvent>,
    ) -> bool {
        match action {
            Action::Quit => {
                self.mode = AppMode::Quit;
                false
            }

            Action::ClearSearchOrQuit => {
                if self.file_system.search_clear() {
                    return true;
                }
                self.mode = AppMode::Quit;
                false
            }

            Action::SelectPrev => self.file_system.select_prev(),

            Action::SelectNext => self.file_system.select_next(),

            Action::SelectPageDown => self.file_system.select_page_down(Self::PAGE_STEP),

            Action::SelectPageUp => self.file_system.select_page_up(Self::PAGE_STEP),

            Action::SelectFirst => self.file_system.select_first(),

            Action::SelectLast => self.file_system.select_last(),

            Action::OpenSelected => match self.file_system.open_selected(app_event_sender) {
                Ok(changed) => changed,
                Err(msg) => {
                    self.status_message = Some(msg);
                    true
                }
            },

            Action::MoveToParent => self.file_system.move_out_of_dir(app_event_sender),

            Action::ToggleHidden => {
                self.file_system.toggle_show_hidden();
                true
            }

            Action::CycleSortMode => self.file_system.cycle_sort_mode(),

            Action::NavigateBack => match self.file_system.navigate_back(app_event_sender) {
                Ok(changed) => changed,
                Err(msg) => {
                    self.status_message = Some(msg);
                    true
                }
            },

            Action::NavigateForward => match self.file_system.navigate_forward(app_event_sender) {
                Ok(changed) => changed,
                Err(msg) => {
                    self.status_message = Some(msg);
                    true
                }
            },

            Action::OpenSearch => {
                self.mode = AppMode::Input(AppInputComponent::SearchBar);
                true
            }

            Action::StartRename => {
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
                false
            }

            Action::StartCreateFile => {
                self.mode = AppMode::Input(AppInputComponent::CreateFile {
                    input: TextInput::empty(),
                });
                true
            }

            Action::PromptDelete => {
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
                false
            }

            Action::ReloadDir => {
                self.file_system.reload_current_dir(app_event_sender);
                true
            }

            Action::OpenHelp => {
                self.mode = AppMode::Input(AppInputComponent::HelpDialog {
                    lines: Self::help_dialog_lines(),
                    selected: 0,
                });
                true
            }

            Action::OpenTerminal => {
                if let Err(msg) = self.file_system.open_in_terminal() {
                    self.status_message = Some(msg);
                    return true;
                }
                false
            }

            Action::OpenWith => {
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
                false
            }

            Action::ExecuteInTerminal => match self.file_system.execute_in_terminal() {
                Ok(changed) => changed,
                Err(msg) => {
                    self.status_message = Some(msg);
                    true
                }
            },
        }
    }
}
