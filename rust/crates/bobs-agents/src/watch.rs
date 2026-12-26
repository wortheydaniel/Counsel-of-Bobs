//! Notices when an answer only repeats itself, while it's still being written. A model that gets there can go on until the
//! server has no more room.

use bobs_models::Piece;

/// How often the same thing has to come back.
const TIMES: usize = 4;
/// How long all of that has to be. A table or a drawing has equal lines for a good reason, and a file even more of them, so it
/// takes more in a call.
const LEAST: usize = 8_000;
const LEAST_IN_CALL: usize = 32_000;
/// How much of the end is kept. What comes back can be a quarter of that.
const TAIL: usize = 32_000;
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
        let (text, least) = match piece {
            Piece::Text(text) | Piece::Thinking(text) => (text, LEAST),
            Piece::Call(text) => (text, LEAST_IN_CALL),
        };
        self.tail.extend_from_slice(text.as_bytes());
        self.new += text.len();
        if self.new < EVERY {
            return false;
        }
        self.new = 0;
        self.tail.drain(..self.tail.len().saturating_sub(TAIL));
        repeats(&self.tail, least)
    }
}

/// Whether the end is one piece, at least `TIMES` times in a row and `least` bytes in all.
fn repeats(text: &[u8], least: usize) -> bool {
    (1..=text.len() / TIMES).any(|length| {
        let Some(start) = text.len().checked_sub(least.max(length * TIMES)) else { return false };
        let end = &text[start..];
        // If it's the same after moving it by some length, it's made of pieces of that length.
        end[length..] == end[..end.len() - length]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After how many bytes it notices, if it does. Models send a few letters at a time.
    fn noticed(kind: fn(&str) -> Piece<'_>, text: &str) -> Option<usize> {
        let (mut watch, mut rest) = (Watch::default(), text);
        while !rest.is_empty() {
            let (piece, after) = rest.split_at(rest.ceil_char_boundary(rest.len().min(4)));
            rest = after;
            if watch.add(kind(piece)) {
                return Some(text.len() - rest.len());
            }
        }
        None
    }

    const SAID: fn(&str) -> Piece<'_> = |t| Piece::Text(t);
    const THOUGHT: fn(&str) -> Piece<'_> = |t| Piece::Thinking(t);
    const GIVEN: fn(&str) -> Piece<'_> = |t| Piece::Call(t);

    /// Text of this many bytes that doesn't repeat itself.
    fn passage(bytes: usize) -> String {
        (0..)
            .flat_map(|i: usize| format!("Step {i}: look at part {}. ", i * 7919 % 1009).into_bytes())
            .map(char::from)
            .take(bytes)
            .collect()
    }

    #[test]
    fn the_same_thing_over_and_over_is_noticed_soon() {
        let start = passage(5_000);
        // It has to come back 4 times, and to be 8,000 bytes in all, or 32,000 in a call.
        for (piece, soon) in
            [("\n", 8_000), ("Wait, let me check. ", 8_000), ("ä€😀", 8_000), (&passage(2_500), 10_000), (&passage(8_000), 32_000)]
        {
            let text = start.clone() + &piece.repeat(80_000 / piece.len());
            for (kind, soon) in [(SAID, soon), (THOUGHT, soon), (GIVEN, 32_000)] {
                let at = noticed(kind, &text).map(|at| at - start.len());
                assert!(at.is_some_and(|at| (soon - 50..soon + 600).contains(&at)), "{} bytes: {at:?}, not {soon}", piece.len());
            }
        }
    }

    #[test]
    fn ordinary_work_is_left_alone() {
        let numbers = (1..5_000).map(|i| format!("{i}\n")).collect::<String>();
        let table = (1..500).map(|i| format!("| Part {i} | 0 | 0 | 0 | - |\n")).collect::<String>();
        let empty = "| | | | |\n".repeat(300) + &"0, ".repeat(900) + &"- [ ] \n".repeat(400);
        for text in [numbers, table, empty, include_str!("native.rs").into(), include_str!("../../../docs/USING.md").into()] {
            assert_eq!(noticed(SAID, &text), None, "{}", &text[..40]);
        }
        // Files can have many equal lines for a good reason.
        let rows = "I must not touch the production server.\n".repeat(500) + &"0,0,0,0,0,0\n".repeat(700);
        assert_eq!(noticed(GIVEN, &rows), None);
        // Three times is no reason to stop it, however long it is.
        assert_eq!(noticed(THOUGHT, &passage(8_000).repeat(3)), None);
    }

    #[test]
    fn pieces_of_any_size_are_fine() {
        let stuck = "Wait, let me check. ".repeat(500);
        assert!(Watch::default().add(Piece::Text(&stuck)), "a server can send all of it at once");
        assert!(!Watch::default().add(Piece::Call(&stuck)));
        assert!(!Watch::default().add(Piece::Text(&(stuck.clone() + &passage(600)))), "it went on");
        let mut watch = Watch::default();
        let letters = |watch: &mut Watch| (0..stuck.len()).any(|i| watch.add(Piece::Text("")) || watch.add(Piece::Text(&stuck[i..=i])));
        assert!(letters(&mut watch));
        assert!(watch.tail.len() < TAIL + EVERY);
    }
}
