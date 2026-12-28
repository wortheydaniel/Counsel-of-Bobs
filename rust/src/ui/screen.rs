//! What's on the screen, as a grid of characters. Only what changed is sent to the terminal.

use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    fg: u8,
    bg: u8,
    bold: bool,
}

/// A piece of text with its color.
pub type Span = (Style, String);

const fn plain(fg: u8) -> Style {
    Style { fg, bg: 0, bold: false }
}

const fn bold(fg: u8) -> Style {
    Style { fg, bg: 0, bold: true }
}

impl Style {
    pub const TEXT: Style = plain(40);
    pub const BRIGHT: Style = bold(157);
    pub const WHITE: Style = bold(194);
    pub const DIM: Style = plain(28);
    pub const LINE: Style = plain(28);
    pub const ACCENT: Style = bold(46);
    pub const AGENT: Style = bold(49);
    pub const GOOD: Style = bold(46);
    pub const BAD: Style = bold(196);
    pub const WARN: Style = bold(214);
    pub const ASK: Style = bold(201);
    pub const DONE: Style = bold(51);
    pub const HELP: Style = plain(34);
    pub const CURSOR: Style = Style { fg: 16, bg: 46, bold: false };
    pub const FLASH: Style = Style { fg: 194, bg: 22, bold: true };
    pub const SCROLL: Style = Style { fg: 157, bg: 22, bold: true };

    fn code(self, colors: bool) -> String {
        let weight = if self.bold { "1;" } else { "" };
        if colors {
            return format!("\x1b[0;{weight}38;5;{};48;5;{}m", self.fg, if self.bg == 0 { 16 } else { self.bg });
        }
        let basic = |c| match c {
            0 | 16 => 0,
            196 => 1,
            214 => 3,
            201 => 5,
            49 | 51 => 6,
            157 | 194 => 7,
            _ => 2,
        };
        format!("\x1b[0;{weight}3{};4{}m", basic(self.fg), basic(self.bg))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Cell {
    /// `\0` is the second half of a wide character.
    ch: char,
    style: Style,
}

const BLANK: Cell = Cell { ch: ' ', style: Style::TEXT };

pub struct Screen {
    pub width: usize,
    pub height: usize,
    cells: Vec<Cell>,
    /// What the terminal shows. None before the first time.
    shown: Option<Vec<Cell>>,
}

impl Screen {
    pub fn new(width: usize, height: usize) -> Self {
        Screen { width, height, cells: vec![BLANK; width * height], shown: None }
    }

    pub fn clear(&mut self) {
        self.cells.fill(BLANK);
    }

    /// Write text up to column `end`, and return the column after it. What doesn't fit is left out.
    pub fn put(&mut self, x: usize, y: usize, end: usize, text: &str, style: Style) -> usize {
        let (mut x, end) = (x, end.min(self.width));
        if y >= self.height {
            return x;
        }
        for ch in text.chars() {
            let w = width(ch);
            if w == 0 {
                continue;
            }
            if x + w > end {
                break;
            }
            let at = y * self.width + x;
            self.cells[at] = Cell { ch, style };
            if w == 2 {
                self.cells[at + 1] = Cell { ch: '\0', style };
            }
            x += w;
        }
        x
    }

    /// Fill the rest of a row up to column `end`.
    pub fn fill(&mut self, x: usize, y: usize, end: usize, ch: char, style: Style) {
        self.put(x, y, end, &ch.to_string().repeat(end.saturating_sub(x)), style);
    }

    /// Several pieces of text after each other.
    pub fn spans(&mut self, x: usize, y: usize, end: usize, spans: &[Span]) -> usize {
        spans.iter().fold(x, |x, (style, text)| self.put(x, y, end, text, *style))
    }

    /// What to send to the terminal to get from what it shows to this.
    pub fn changes(&mut self, colors: bool) -> String {
        let mut out = String::new();
        let (mut style, mut cursor) = (None, None);
        for (i, cell) in self.cells.iter().enumerate() {
            let same = self.shown.as_ref().is_some_and(|s| s[i] == *cell);
            // Half of a wide character can only be drawn with the other half.
            let half = cell.ch == '\0' || self.cells.get(i + 1).is_some_and(|n| n.ch == '\0');
            let same = same && (!half || self.shown.as_ref().is_some_and(|s| s.get(i + 1) == self.cells.get(i + 1)));
            if same || cell.ch == '\0' {
                continue;
            }
            let (x, y) = (i % self.width, i / self.width);
            if cursor != Some((x, y)) {
                let _ = write!(out, "\x1b[{};{}H", y + 1, x + 1);
            }
            if style != Some(cell.style) {
                out += &cell.style.code(colors);
                style = Some(cell.style);
            }
            out.push(cell.ch);
            // After the last column, terminals differ on where the cursor is.
            cursor = Some((x + width(cell.ch), y)).filter(|(x, _)| *x < self.width);
        }
        self.shown = Some(self.cells.clone());
        if out.is_empty() { out } else { format!("\x1b[?2026h{out}\x1b[?2026l") } // shown all at once, where supported
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        let row = |r: &[Cell]| r.iter().map(|c| c.ch).filter(|c| *c != '\0').collect::<String>().trim_end().to_string();
        self.cells.chunks(self.width).map(row).collect::<Vec<_>>().join("\n")
    }
}

/// How many columns a character takes. Characters that only change the one before them are left out.
pub fn width(ch: char) -> usize {
    match ch as u32 {
        0..=0x1f | 0x7f..=0x9f | 0xad => 0,
        0x300..=0x36f | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0x20d0..=0x20ff | 0xfe00..=0xfe0f | 0xfeff => 0,
        0x1f3fb..=0x1f3ff | 0xe0000..=0xe01ef => 0,
        0x1100..=0x115f | 0x231a..=0x231b | 0x23e9..=0x23ec | 0x23f0 | 0x23f3 | 0x25fd..=0x25fe | 0x2614..=0x2615 => 2,
        0x2648..=0x2653 | 0x267f | 0x2693 | 0x26a1 | 0x26aa..=0x26ab | 0x26bd..=0x26be | 0x26c4..=0x26c5 | 0x26ce => 2,
        0x26d4 | 0x26ea | 0x26f2..=0x26f3 | 0x26f5 | 0x26fa | 0x26fd | 0x2705 | 0x270a..=0x270b | 0x2728 | 0x274c => 2,
        0x274e | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27b0 | 0x27bf | 0x2b1b..=0x2b1c | 0x2b50 | 0x2b55 => 2,
        0x2e80..=0x303e | 0x3041..=0xa4cf | 0xa960..=0xa97f | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe6f => 2,
        0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f004 | 0x1f0cf | 0x1f18e | 0x1f191..=0x1f19a | 0x1f200..=0x1f320 => 2,
        0x1f32d..=0x1f335 | 0x1f337..=0x1f37c | 0x1f37e..=0x1f393 | 0x1f3a0..=0x1f3ca | 0x1f3cf..=0x1f3d3 => 2,
        0x1f3e0..=0x1f3f0 | 0x1f3f4 | 0x1f3f8..=0x1f43e | 0x1f440 | 0x1f442..=0x1f4fc | 0x1f4ff..=0x1f53d => 2,
        0x1f54b..=0x1f54e | 0x1f550..=0x1f567 | 0x1f57a | 0x1f595..=0x1f596 | 0x1f5a4 | 0x1f5fb..=0x1f64f => 2,
        0x1f680..=0x1f6c5 | 0x1f6cc | 0x1f6d0..=0x1f6d2 | 0x1f6d5..=0x1f6d7 | 0x1f6dc..=0x1f6df | 0x1f6eb..=0x1f6ec => 2,
        0x1f6f4..=0x1f6fc | 0x1f7e0..=0x1f7eb | 0x1f7f0 | 0x1f90c..=0x1f93a | 0x1f93c..=0x1f945 | 0x1f947..=0x1f9ff => 2,
        0x1fa70..=0x1faff | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

pub fn text_width(text: &str) -> usize {
    text.chars().map(width).sum()
}

/// Text cut to fit, with an ellipsis if something is missing.
pub fn clip(text: &str, max: usize) -> String {
    if text_width(text) <= max {
        return text.into();
    }
    let (mut out, mut used) = (String::new(), 1);
    for ch in text.chars() {
        used += width(ch);
        if used > max {
            break;
        }
        out.push(ch);
    }
    if max > 0 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changes_are_sent() {
        let mut s = Screen::new(20, 3);
        s.put(0, 1, 20, "hello there", Style::TEXT);
        assert!(s.changes(true).contains("hello there"));
        assert_eq!(s.changes(true), "");
        s.clear();
        s.put(0, 1, 20, "hello THere", Style::TEXT);
        let out = s.changes(true);
        assert!(out.contains("\x1b[2;7H") && out.contains("TH") && !out.contains("hello"), "{out:?}");
    }

    #[test]
    fn wide_characters_keep_the_columns_straight() {
        let mut s = Screen::new(6, 1);
        assert_eq!(s.put(0, 0, 6, "a日本語", Style::TEXT), 5, "the last one has only half a place left");
        s.put(5, 0, 6, "|", Style::TEXT);
        assert_eq!(s.text(), "a日本|");
        s.changes(true);
        s.put(1, 0, 6, "xy", Style::TEXT);
        assert!(s.changes(true).contains("xy"));
        assert_eq!((clip("日本語", 5), clip("abc", 3), clip("abcd", 3)), ("日本…".into(), "abc".into(), "ab…".into()));
        assert_eq!(text_width("👩\u{200d}💻e\u{301}"), 5);
    }
}
