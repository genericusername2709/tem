use std::collections::VecDeque;

use strsim::jaro_winkler;

const FUZZY_MATCH_THRESHOLD: f64 = 0.75;
pub const SEARCH_HISTORY_LIMIT: usize = 255;

/// Holds the active search query, bounded query history, and history-browsing draft state.
pub struct SearchState {
    query: String,
    parsed_query: ParsedQuery,
    history: VecDeque<String>,
    history_cursor: Option<usize>,
    draft: Option<String>,
}

impl Default for SearchState {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchState {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            parsed_query: ParsedQuery::new(""),
            history: VecDeque::with_capacity(SEARCH_HISTORY_LIMIT),
            history_cursor: None,
            draft: None,
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.parsed_query = ParsedQuery::new(&self.query);
        self.history_cursor = None;
        self.draft = None;
    }

    pub fn reset_query(&mut self) {
        self.query.clear();
        self.parsed_query = ParsedQuery::new("");
        self.history_cursor = None;
        self.draft = None;
    }

    pub fn push_char(&mut self, c: char) {
        self.history_cursor = None;
        self.draft = None;
        self.query.push(c);
        self.parsed_query = ParsedQuery::new(&self.query);
    }

    pub fn pop_char(&mut self) -> bool {
        self.history_cursor = None;
        self.draft = None;
        if self.query.pop().is_some() {
            self.parsed_query = ParsedQuery::new(&self.query);
            true
        } else {
            false
        }
    }

    pub fn history_prev(&mut self) -> bool {
        if self.history.is_empty() {
            return false;
        }
        let next_cursor = match self.history_cursor {
            None => {
                self.draft = Some(self.query.clone());
                self.history.len() - 1
            }
            Some(0) => return false,
            Some(idx) => idx - 1,
        };
        self.history_cursor = Some(next_cursor);
        self.query = self.history[next_cursor].clone();
        self.parsed_query = ParsedQuery::new(&self.query);
        true
    }

    pub fn history_next(&mut self) -> bool {
        let Some(curr_cursor) = self.history_cursor else {
            return false;
        };
        if curr_cursor + 1 < self.history.len() {
            let next_cursor = curr_cursor + 1;
            self.history_cursor = Some(next_cursor);
            self.query = self.history[next_cursor].clone();
        } else {
            self.history_cursor = None;
            self.query = self.draft.take().unwrap_or_default();
        }
        self.parsed_query = ParsedQuery::new(&self.query);
        true
    }

    pub fn commit(&mut self) -> bool {
        self.history_cursor = None;
        self.draft = None;
        let trimmed = self.query.trim();
        if !trimmed.is_empty() && self.history.back().map(String::as_str) != Some(trimmed) {
            if self.history.len() >= SEARCH_HISTORY_LIMIT {
                self.history.pop_front();
            }
            self.history.push_back(trimmed.to_string());
        }
        true
    }

    pub fn clear(&mut self) -> bool {
        self.history_cursor = None;
        self.draft = None;
        if self.query.is_empty() {
            return false;
        }
        self.query.clear();
        self.parsed_query = ParsedQuery::new("");
        true
    }

    pub fn parsed_query(&self) -> &ParsedQuery {
        &self.parsed_query
    }

    #[cfg(test)]
    pub fn history(&self) -> &VecDeque<String> {
        &self.history
    }

    #[cfg(test)]
    pub fn is_browsing_history(&self) -> bool {
        self.history_cursor.is_some()
    }

    #[cfg(test)]
    pub fn has_draft(&self) -> bool {
        self.draft.is_some()
    }
}

enum QueryTerm {
    AnyDot,
    Extension(String),
    Text { term: String, allow_fuzzy: bool },
}

/// Pre-parsed search query that splits and normalizes query terms once so matching
/// across many filenames avoids repeated query allocations.
pub struct ParsedQuery {
    terms: Vec<QueryTerm>,
}

impl ParsedQuery {
    pub fn new(query: &str) -> Self {
        let q = query.trim().to_lowercase();
        let terms = q
            .split_whitespace()
            .map(|term| {
                if let Some(ext_query) = term.strip_prefix('.') {
                    if ext_query.is_empty() {
                        QueryTerm::AnyDot
                    } else {
                        QueryTerm::Extension(ext_query.to_string())
                    }
                } else {
                    QueryTerm::Text {
                        allow_fuzzy: term.chars().count() >= 3,
                        term: term.to_string(),
                    }
                }
            })
            .collect();
        Self { terms }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    pub fn matches(&self, filename: &str) -> bool {
        if self.terms.is_empty() {
            return true;
        }

        let name_lower = filename.to_lowercase();

        // Split filename into stem and optional extension once
        let (stem_lower, ext_lower) = match name_lower.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s, Some(e)),
            _ => (name_lower.as_str(), None),
        };

        // Lazily split stem tokens only if a fuzzy check needs them
        let mut tokens: Option<Vec<&str>> = None;

        self.terms.iter().all(|term| match term {
            QueryTerm::AnyDot => name_lower.contains('.'),
            QueryTerm::Extension(ext_query) => {
                ext_lower.is_some_and(|ext| ext.starts_with(ext_query.as_str()))
                    || name_lower
                        .strip_prefix('.')
                        .is_some_and(|rest| rest.starts_with(ext_query.as_str()))
            }
            QueryTerm::Text { term, allow_fuzzy } => {
                if stem_lower.contains(term.as_str()) {
                    return true;
                }
                if !*allow_fuzzy {
                    return false;
                }
                if jaro_winkler(term, stem_lower) >= FUZZY_MATCH_THRESHOLD {
                    return true;
                }
                let tok_list = tokens.get_or_insert_with(|| {
                    stem_lower
                        .split(['_', '-', '.', ' '])
                        .filter(|tok| !tok.is_empty())
                        .collect()
                });
                tok_list
                    .iter()
                    .any(|&tok| jaro_winkler(term, tok) >= FUZZY_MATCH_THRESHOLD)
            }
        })
    }
}

#[cfg(test)]
pub fn file_name_matches(filename: &str, query: &str) -> bool {
    ParsedQuery::new(query).matches(filename)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_or_whitespace_query_matches_everything() {
        assert!(file_name_matches("main.rs", ""));
        assert!(file_name_matches("main.rs", "   \t  "));
        assert!(file_name_matches(".gitignore", ""));
    }

    #[test]
    fn substring_and_case_insensitive_matching() {
        assert!(file_name_matches("Cargo.toml", "cargo"));
        assert!(file_name_matches("Cargo.toml", "ARGO"));
        assert!(file_name_matches("my_long_filename.txt", "LONG"));
        assert!(!file_name_matches("Cargo.toml", "readme"));
    }

    #[test]
    fn extension_queries() {
        assert!(file_name_matches("main.rs", ".rs"));
        assert!(file_name_matches("main.RS", ".rs"));
        assert!(!file_name_matches("Cargo.toml", ".rs"));

        assert!(file_name_matches("Cargo.toml", ".to"));
        assert!(file_name_matches("Cargo.toml", "."));
        assert!(!file_name_matches("Makefile", "."));
    }

    #[test]
    fn multi_term_and_queries() {
        assert!(file_name_matches("user_profile_settings.rs", "user sett .rs"));
        assert!(!file_name_matches("user_profile_settings.rs", "user missing .rs"));
        assert!(!file_name_matches("user_profile_settings.txt", "user sett .rs"));
    }

    #[test]
    fn fuzzy_matching_and_short_term_behavior() {
        // Fuzzy match works for >= 3 char terms (typo / transposition)
        assert!(file_name_matches("configuration.json", "confguration"));
        assert!(file_name_matches("my_controller_test.rs", "controler"));

        // 1-2 char terms do not fuzzy-match
        assert!(!file_name_matches("config.rs", "cz"));
        assert!(!file_name_matches("config.rs", "x"));
        assert!(file_name_matches("config.rs", "co"));
    }

    #[test]
    fn dotfiles_without_stem() {
        assert!(file_name_matches(".gitignore", "git"));
        assert!(file_name_matches(".gitignore", "gitignore"));
        assert!(file_name_matches(".gitignore", "."));
        assert!(file_name_matches(".gitignore", ".git"));
        assert!(file_name_matches(".git", ".git"));
        assert!(file_name_matches(".env.local", ".env"));
        assert!(file_name_matches(".env.local", ".local"));
        assert!(!file_name_matches("my_git.txt", ".git"));
    }

    #[test]
    fn parsed_query_reused_across_multiple_filenames() {
        let query = ParsedQuery::new("conf .rs");
        assert!(!query.is_empty());
        assert!(query.matches("config.rs"));
        assert!(query.matches("confguration_loader.rs"));
        assert!(!query.matches("config.toml"));
        assert!(!query.matches("main.rs"));

        let empty = ParsedQuery::new("   ");
        assert!(empty.is_empty());
        assert!(empty.matches("anything.txt"));
    }

    #[test]
    fn search_state_caches_parsed_query_across_mutations() {
        let mut state = SearchState::new();
        assert!(state.parsed_query().is_empty());

        state.push_char('.');
        state.push_char('r');
        state.push_char('s');
        assert!(state.parsed_query().matches("main.rs"));
        assert!(!state.parsed_query().matches("Cargo.toml"));

        assert!(state.commit());
        assert!(state.pop_char());
        assert!(state.parsed_query().matches("main.rs"));
        assert!(state.parsed_query().matches("notes.rst"));
        assert!(!state.parsed_query().matches("README.md"));

        assert!(state.clear());
        assert!(state.parsed_query().is_empty());

        state.set_query("cargo".to_string());
        assert!(state.parsed_query().matches("Cargo.toml"));
        assert!(!state.parsed_query().matches("main.rs"));

        assert!(state.history_prev());
        assert_eq!(state.query(), ".rs");
        assert!(state.parsed_query().matches("main.rs"));
        assert!(!state.parsed_query().matches("Cargo.toml"));

        assert!(state.history_next());
        assert_eq!(state.query(), "cargo");
        assert!(state.parsed_query().matches("Cargo.toml"));

        state.reset_query();
        assert!(state.parsed_query().is_empty());
    }
}
