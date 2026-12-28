//! Small jobs with text that several parts need.

/// Everything on one line, with single spaces.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first `n` characters.
pub fn first(text: &str, n: usize) -> &str {
    text.char_indices().nth(n).map_or(text, |(i, _)| &text[..i])
}

/// Where a piece of text is, whatever the case of its letters (ASCII ones).
pub fn find_any_case(text: &str, what: &str) -> Option<usize> {
    let (text, what) = (text.as_bytes(), what.as_bytes());
    text.windows(what.len().max(1)).position(|w| w.eq_ignore_ascii_case(what))
}

/// Whether it starts with this, whatever the case and with any spaces before it.
pub fn starts_with(text: &str, what: &str) -> bool {
    text.trim_start().get(..what.len()).is_some_and(|start| start.eq_ignore_ascii_case(what))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_are_cut_between_characters() {
        assert_eq!((first("a日本", 2), first("ab", 5)), ("a日", "ab"));
        assert_eq!((find_any_case("No Session", "session"), starts_with("  Blocked: x", "BLOCKED")), (Some(3), true));
    }
}
