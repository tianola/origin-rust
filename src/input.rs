//! Single-line text field shared by search, sign-in and addon install.
//! Cursor-aware, paste-sanitising, maskable. The masked display string
//! is the only thing ever handed to the renderer for a password, so the
//! real value never enters the glyph/layout cache.

#[derive(Debug, Clone)]
pub struct TextField {
    value: String,
    /// Cursor position in chars (0..=char count).
    cursor: usize,
    pub masked: bool,
    pub max_chars: usize,
}

impl TextField {
    pub fn new(masked: bool, max_chars: usize) -> Self {
        TextField {
            value: String::new(),
            cursor: 0,
            masked,
            max_chars,
        }
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub fn clear(&mut self) {
        self.value.clear();
        self.cursor = 0;
    }

    pub fn set(&mut self, v: &str) {
        self.value = v.chars().take(self.max_chars).collect();
        self.cursor = self.value.chars().count();
    }

    fn byte_at(&self, char_idx: usize) -> usize {
        self.value
            .char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(self.value.len())
    }

    /// Insert typed or pasted text at the cursor. Newlines/tabs and
    /// other control chars are stripped (single-line fields); the
    /// length cap is enforced. Returns true if anything changed.
    pub fn insert(&mut self, text: &str) -> bool {
        let clean: String = text
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        if clean.is_empty() {
            return false;
        }
        let room = self
            .max_chars
            .saturating_sub(self.value.chars().count());
        if room == 0 {
            return false;
        }
        let take: String = clean.chars().take(room).collect();
        let at = self.byte_at(self.cursor);
        self.value.insert_str(at, &take);
        self.cursor += take.chars().count();
        true
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = self.byte_at(self.cursor - 1);
        let end = self.byte_at(self.cursor);
        self.value.replace_range(start..end, "");
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.value.chars().count() {
            return;
        }
        let start = self.byte_at(self.cursor);
        let end = self.byte_at(self.cursor + 1);
        self.value.replace_range(start..end, "");
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }
    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.value.chars().count());
    }
    pub fn home(&mut self) {
        self.cursor = 0;
    }
    pub fn end(&mut self) {
        self.cursor = self.value.chars().count();
    }

    /// What the renderer may see. Masked fields render bullets only.
    pub fn display(&self) -> String {
        if self.masked {
            "•".repeat(self.value.chars().count())
        } else {
            self.value.clone()
        }
    }

    /// Display text scrolled so the cursor end is visible: returns the
    /// tail that fits `max_chars` display chars, plus the cursor's
    /// char offset inside that tail. Long pasted URLs stay editable.
    pub fn display_tail(&self, max_chars: usize) -> (String, usize) {
        let disp = self.display();
        let total = disp.chars().count();
        if total <= max_chars {
            return (disp, self.cursor);
        }
        let start = total - max_chars;
        let tail: String = disp.chars().skip(start).collect();
        (tail, self.cursor.saturating_sub(start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_paste_sanitises_and_caps() {
        let mut f = TextField::new(false, 10);
        assert!(f.insert("ab\ncd\tef"));
        assert_eq!(f.value(), "abcdef");
        f.insert("ghijklmnop");
        assert_eq!(f.value().chars().count(), 10);
        assert!(!f.insert("x"));
    }

    #[test]
    fn cursor_editing_and_masking() {
        let mut f = TextField::new(true, 64);
        f.insert("secret");
        assert_eq!(f.display(), "••••••");
        assert!(!f.display().contains("secret"));
        f.left();
        f.left();
        f.backspace();
        assert_eq!(f.value(), "secet");
        f.delete();
        assert_eq!(f.value(), "sect");
        f.home();
        f.insert("X");
        assert_eq!(f.value(), "Xsect");
        f.end();
        f.insert("!");
        assert_eq!(f.value(), "Xsect!");
    }

    #[test]
    fn display_tail_scrolls_long_values() {
        let mut f = TextField::new(false, 500);
        f.insert(&"a".repeat(100));
        let (tail, cur) = f.display_tail(20);
        assert_eq!(tail.chars().count(), 20);
        assert_eq!(cur, 20);
    }
}
