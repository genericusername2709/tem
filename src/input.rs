/// Single-line UTF-8 text input buffer with a char-boundary-safe byte cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextInput {
    buffer: String,
    cursor: usize,
}

impl TextInput {
    pub fn new(initial: impl Into<String>) -> Self {
        let buffer = initial.into();
        let cursor = buffer.len();
        Self { buffer, cursor }
    }

    pub fn empty() -> Self {
        Self {
            buffer: String::new(),
            cursor: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.buffer
    }

    pub fn cursor_byte_offset(&self) -> usize {
        self.cursor
    }

    pub fn insert(&mut self, ch: char) {
        self.buffer.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
    }

    pub fn backspace(&mut self) -> bool {
        let Some((prev, _)) = self.buffer[..self.cursor].char_indices().next_back() else {
            return false;
        };
        self.buffer.remove(prev);
        self.cursor = prev;
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.cursor >= self.buffer.len() {
            return false;
        }
        self.buffer.remove(self.cursor);
        true
    }

    pub fn move_left(&mut self) -> bool {
        let Some((prev, _)) = self.buffer[..self.cursor].char_indices().next_back() else {
            return false;
        };
        self.cursor = prev;
        true
    }

    pub fn move_right(&mut self) -> bool {
        let Some(ch) = self.buffer[self.cursor..].chars().next() else {
            return false;
        };
        self.cursor += ch.len_utf8();
        true
    }

    pub fn move_home(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor = 0;
        true
    }

    pub fn move_end(&mut self) -> bool {
        if self.cursor == self.buffer.len() {
            return false;
        }
        self.cursor = self.buffer.len();
        true
    }

    pub fn clear_to_start(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.buffer.drain(..self.cursor);
        self.cursor = 0;
        true
    }

    pub fn delete_word_back(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let before = &self.buffer[..self.cursor];
        let mut new_cursor = 0;
        let mut seen_non_ws = false;
        for (idx, ch) in before.char_indices().rev() {
            if ch.is_whitespace() {
                if seen_non_ws {
                    new_cursor = idx + ch.len_utf8();
                    break;
                }
            } else {
                seen_non_ws = true;
            }
        }
        self.buffer.drain(new_cursor..self.cursor);
        self.cursor = new_cursor;
        true
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set(&mut self, value: impl Into<String>) {
        self.buffer = value.into();
        self.cursor = self.buffer.len();
    }
}

#[cfg(test)]
mod tests {
    use super::TextInput;

    #[test]
    fn empty_and_new_initialize_cursor_at_end() {
        let empty = TextInput::empty();
        assert_eq!(empty.as_str(), "");
        assert_eq!(empty.cursor_byte_offset(), 0);

        let initial = TextInput::new("café");
        assert_eq!(initial.as_str(), "café");
        assert_eq!(initial.cursor_byte_offset(), "café".len());
    }

    #[test]
    fn movement_and_middle_insert_backspace_delete_handle_utf8() {
        let mut input = TextInput::new("a你好z");
        assert_eq!(input.cursor_byte_offset(), 8); // 1 + 3 + 3 + 1

        assert!(!input.move_right());
        assert!(!input.delete());

        // Move left across 'z' and '好'
        assert!(input.move_left());
        assert_eq!(input.cursor_byte_offset(), 7);
        assert!(input.move_left());
        assert_eq!(input.cursor_byte_offset(), 4);

        // Insert multi-byte char in middle
        input.insert('é');
        assert_eq!(input.as_str(), "a你é好z");
        assert_eq!(input.cursor_byte_offset(), 6);

        // Delete removes '好' at cursor without moving cursor
        assert!(input.delete());
        assert_eq!(input.as_str(), "a你éz");
        assert_eq!(input.cursor_byte_offset(), 6);

        // Backspace removes 'é' before cursor
        assert!(input.backspace());
        assert_eq!(input.as_str(), "a你z");
        assert_eq!(input.cursor_byte_offset(), 4);

        // Home and End
        assert!(input.move_home());
        assert_eq!(input.cursor_byte_offset(), 0);
        assert!(!input.move_home());
        assert!(!input.move_left());
        assert!(!input.backspace());

        assert!(input.move_end());
        assert_eq!(input.cursor_byte_offset(), "a你z".len());
        assert!(!input.move_end());
    }

    #[test]
    fn clear_to_start_preserves_trailing_text() {
        let mut input = TextInput::new("hello world");
        assert!(!TextInput::empty().clear_to_start());

        for _ in 0..5 {
            assert!(input.move_left());
        }
        assert_eq!(input.cursor_byte_offset(), 6);

        assert!(input.clear_to_start());
        assert_eq!(input.as_str(), "world");
        assert_eq!(input.cursor_byte_offset(), 0);
        assert!(!input.clear_to_start());
    }

    #[test]
    fn delete_word_back_handles_spaces_middle_cursor_and_utf8() {
        assert!(!TextInput::empty().delete_word_back());

        let mut input = TextInput::new("café bar   ");
        assert!(input.delete_word_back());
        assert_eq!(input.as_str(), "café ");
        assert_eq!(input.cursor_byte_offset(), "café ".len());

        assert!(input.delete_word_back());
        assert_eq!(input.as_str(), "");
        assert_eq!(input.cursor_byte_offset(), 0);

        // Middle cursor only deletes word before cursor
        input.set("one two three");
        for _ in 0.." three".len() {
            assert!(input.move_left());
        }
        assert!(input.delete_word_back());
        assert_eq!(input.as_str(), "one  three");
        assert_eq!(input.cursor_byte_offset(), 4);

        // Whitespace-only prefix clears to start
        input.set("   ");
        assert!(input.delete_word_back());
        assert_eq!(input.as_str(), "");
        assert_eq!(input.cursor_byte_offset(), 0);
    }
}
