//! Keyboard type-to-jump (LIB-165, `alphanumericshortcuts.js`).

/// Inactivity before jumping.
pub const JUMP_DELAY_MS: u64 = 2000;
/// Maximum typed characters.
pub const MAX_CHARS: usize = 3;

/// Typed-text buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Jump {
    text: String,
}

impl Jump {
    /// Feed a key's text (no modifiers). Returns true when it was accepted (letter or digit and
    /// the buffer is not full).
    pub fn push(&mut self, key: &str) -> bool {
        let mut chars = key.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else { return false };
        if !(c.is_alphanumeric() || c == '#') || self.text.chars().count() >= MAX_CHARS {
            return false;
        }
        self.text.push(c);
        true
    }

    /// Text shown in the overlay.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Take the buffer when the timer fires.
    pub fn take(&mut self) -> String {
        std::mem::take(&mut self.text)
    }
}

/// Index of the first card whose prefix starts with `typed` (upper-cased); `#` jumps to the
/// first card.
pub fn find(prefixes: &[String], typed: &str) -> Option<usize> {
    if typed.is_empty() {
        return None;
    }
    if typed == "#" {
        return (!prefixes.is_empty()).then_some(0);
    }
    let t = typed.to_uppercase();
    prefixes.iter().position(|p| p.starts_with(&t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_and_find() {
        let mut j = Jump::default();
        assert!(j.push("m") && j.push("a") && j.push("t"));
        assert!(!j.push("r"), "max 3");
        assert!(!j.push("ab"));
        assert_eq!(j.text(), "mat");
        let typed = j.take();
        assert_eq!(j.text(), "");
        let p = vec!["ALI".to_string(), "MAD".to_string(), "MAT".to_string()];
        assert_eq!(find(&p, &typed), Some(2));
        assert_eq!(find(&p, "m"), Some(1));
        assert_eq!(find(&p, "#"), Some(0));
        assert_eq!(find(&p, "z"), None);
    }
}
