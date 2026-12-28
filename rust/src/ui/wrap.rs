//! Wraps text at spaces by display column width.

use super::screen::width;

/// Lines of at most `max` columns. Spaces inside a line stay as they are. No text gives no lines.
pub fn wrap(text: &str, max: usize) -> Vec<String> {
    let max = max.max(2); // room for one wide character
    let mut pieces = pieces(text).into_iter().rev().collect::<Vec<_>>();
    let mut lines = Vec::new();
    let length = |piece: &str| piece.chars().map(width).sum::<usize>();
    let blank = |piece: &String| piece.starts_with(' ');
    while !pieces.is_empty() {
        let (mut line, mut used) = (Vec::new(), 0);
        if !lines.is_empty() {
            pieces.pop_if(|p| blank(p));
        }
        while let Some(piece) = pieces.pop_if(|p| used + length(p) <= max) {
            used += length(&piece);
            line.push(piece);
        }
        // A word that doesn't fit on any line is cut.
        if let Some(word) = pieces.pop_if(|p| length(p) > max) {
            let mut end = 0;
            for ch in word.chars() {
                used += width(ch);
                if used > max {
                    break;
                }
                end += ch.len_utf8();
            }
            line.push(word[..end].to_string());
            pieces.push(word[end..].to_string());
        }
        line.pop_if(|p| p.is_empty());
        line.pop_if(|p| blank(p));
        if !line.is_empty() {
            lines.push(line.concat());
        }
    }
    lines
}

/// Words and the spaces between them.
fn pieces(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for ch in text.chars() {
        let ch = if ch.is_whitespace() { ' ' } else { ch };
        match out.last_mut() {
            Some(last) if last.starts_with(' ') == (ch == ' ') => last.push(ch),
            _ => out.push(ch.into()),
        }
    }
    out
}

/// Without what a grid of characters can't show: control characters and those without a width.
pub fn clean(text: &str) -> String {
    text.chars().map(|c| if c == '\t' { "  ".into() } else { c.to_string() }).filter(|c| c.chars().any(|c| width(c) > 0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_at_spaces() {
        for (text, max, want) in [
            ("one two three", 7, vec!["one two", "three"]),
            ("  lead  and   more ", 9, vec!["  lead", "and", "more"]),
            ("abcdefghij kl", 4, vec!["abcd", "efgh", "ij", "kl"]),
            ("ab cdefghij", 5, vec!["ab cd", "efghi", "j"]),
            ("a-long-word x", 6, vec!["a-long", "-word", "x"]),
            ("", 5, vec![]),
            ("   ", 5, vec![]),
        ] {
            assert_eq!(wrap(text, max), want, "{text:?} {max}");
        }
    }

    #[test]
    fn nothing_is_wider_than_asked_and_nothing_hangs() {
        let text = "日本語 wide 👩\u{200d}💻👩  and   averyveryverylongword";
        for max in 0..30 {
            for line in wrap(text, max) {
                assert!(line.chars().map(width).sum::<usize>() <= max.max(2), "{max}: {line:?}");
            }
        }
        assert_eq!(clean("a\tb\u{7}c\u{200b}日"), "a  bc日");
    }
}
