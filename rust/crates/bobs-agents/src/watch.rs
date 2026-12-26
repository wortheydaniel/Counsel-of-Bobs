//! Notices when an answer only repeats itself, while it's still being written. A model that gets there doesn't stop on its own.

use bobs_models::Piece;

/// How much of the end is kept.
const TAIL: usize = 8_000;
/// It looks again after about this much new text. That's soon enough, and costs next to nothing.
const EVERY: usize = 500;

/// The end of an answer, with its thinking and the calls it makes.
#[derive(Default)]
pub struct Watch {
    tail: Vec<u8>,
    new: usize,
}

impl Watch {
    /// Take in the next piece. True if the end is the same thing over and over.
    pub fn add(&mut self, piece: Piece) -> bool {
        let (Piece::Text(text) | Piece::Thinking(text) | Piece::Call(text)) = piece;
        self.tail.extend_from_slice(text.as_bytes());
        self.new += text.len();
        if self.new < EVERY {
            return false;
        }
        self.new = 0;
        self.tail.drain(..self.tail.len().saturating_sub(TAIL));
        // A file can have many equal lines for a good reason, so in a call it takes more.
        let short = !matches!(piece, Piece::Call(_)) && repeats(&self.tail, 2_000, 8);
        short || repeats(&self.tail, TAIL, 4)
    }
}

/// Whether the last `size` bytes are one piece, at least `times` times in a row.
fn repeats(text: &[u8], size: usize, times: usize) -> bool {
    let Some(start) = text.len().checked_sub(size) else { return false };
    let end = &text[start..];
    // If it's the same after moving it by some length, it's made of pieces of that length.
    (1..=size / times).any(|length| end[length..] == end[..size - length])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After how many bytes it notices, if it does. Models send a few letters at a time.
    fn noticed(kind: fn(&str) -> Piece<'_>, text: &str) -> Option<usize> {
        let mut watch = Watch::default();
        let letters: Vec<char> = text.chars().collect();
        letters.chunks(4).position(|c| watch.add(kind(&c.iter().collect::<String>()))).map(|i| i * 4)
    }

    #[test]
    fn the_same_thing_over_and_over_is_noticed_soon() {
        let start = "First I'll look at the files. ".to_string() + &(0..200).map(|i| format!("Line {i} is fine. ")).collect::<String>();
        let paragraph = (0..30).map(|i| format!("Step {i}: look at part {}. ", i * 7)).collect::<String>();
        for (piece, soon) in [("\n", 3_000), ("Wait, let me check. ", 3_000), ("ä€😀", 5_000), (&*paragraph, 9_000)] {
            let at = noticed(|t| Piece::Thinking(t), &(start.clone() + &piece.repeat(20_000 / piece.len())));
            assert!(at.is_some_and(|at| (start.len()..start.len() + soon).contains(&at)), "{piece:?}: {at:?}");
        }
    }

    #[test]
    fn ordinary_work_is_left_alone() {
        let numbers = (1..5_000).map(|i| format!("{i}\n")).collect::<String>();
        let table = (1..500).map(|i| format!("| Part {i} | 0 | 0 | 0 | - |\n")).collect::<String>();
        for text in [numbers, table, include_str!("native.rs").into(), include_str!("../../../docs/USING.md").into()] {
            assert_eq!(noticed(|t| Piece::Text(t), &text), None, "{}", &text[..40]);
        }
        // 5,000 bytes of empty rows in a file are fine. For ever isn't.
        let rows = "0,0,0,0,0,0\n".repeat(400);
        assert_eq!(noticed(|t| Piece::Call(t), &rows), None);
        assert!(noticed(|t| Piece::Call(t), &rows.repeat(10)).is_some());
    }
}
