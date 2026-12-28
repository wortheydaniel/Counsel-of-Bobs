//! Notices when an agent is stuck.
//!
//! Nothing limits how much an agent thinks, writes or does, or how long it works. It's watched instead:
//!
//! - repeating: the end of what it writes is the same piece over and over
//! - the same step: the same command with the same result again and again
//!
//! It only sees the same words again. An agent that goes in circles with new words each time is for a person to notice.

use std::collections::BTreeMap;

/// The same step with the same result this often: it's stopped and told.
const SAME_STOP: u32 = 12;

/// Watches the end of an answer for repeated text.
#[derive(Default)]
pub struct Watch {
    tail: Vec<u8>,
    new: usize,
}

impl Watch {
    /// How often the same thing has to come back.
    const TIMES: usize = 4;
    /// How long all of that has to be. A table or a drawing has equal lines for a good reason.
    const LEAST: usize = 8_000;
    /// How much of the end is kept. What comes back can be a quarter of that.
    const TAIL: usize = 32_000;
    /// It looks again after about this much new text. That's soon enough, and costs next to nothing.
    const LOOK: usize = 500;

    /// Take in the next piece. True if the end is the same thing over and over.
    pub fn add(&mut self, text: &str) -> bool {
        self.tail.extend_from_slice(text.as_bytes());
        self.new += text.len();
        if self.new < Self::LOOK {
            return false;
        }
        self.new = 0;
        self.tail.drain(..self.tail.len().saturating_sub(Self::TAIL));
        repeats(&self.tail, Self::LEAST)
    }
}

/// Whether the end is one piece, several times in a row and `least` bytes in all.
fn repeats(text: &[u8], least: usize) -> bool {
    (1..=text.len() / Watch::TIMES).any(|length| {
        let Some(start) = text.len().checked_sub(least.max(length * Watch::TIMES)) else { return false };
        let end = &text[start..];
        // If it's the same after moving it by some length, it's made of pieces of that length.
        end[length..] == end[..end.len() - length]
    })
}

/// Counts the same step done again.
#[derive(Default)]
pub struct Same(BTreeMap<String, u32>);

impl Same {
    /// Add a step with its result. True if it was done far too often.
    pub fn add(&mut self, step: String) -> bool {
        let n = self.0.entry(step).or_default();
        *n += 1;
        *n >= SAME_STOP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_work_is_left_alone() {
        let noticed = |text: &str| {
            let mut watch = Watch::default();
            let all: Vec<char> = text.chars().collect();
            all.chunks(4).any(|c| watch.add(&c.iter().collect::<String>()))
        };
        let table = (1..500).map(|i| format!("| Part {i} | 0 | 0 | 0 | - |\n")).collect::<String>();
        assert!(!noticed(&table));
        assert!(!noticed(include_str!("stuck.rs")));
        assert!(noticed(&"- [ ] \n".repeat(2000)));
    }

    #[test]
    fn the_same_step_is_stopped_after_a_while() {
        let mut same = Same::default();
        let stopped = (1..).find(|_| same.add("ls\nnothing".into()));
        assert_eq!(stopped, Some(SAME_STOP));
        assert!(!same.add("ls\nsomething".into()), "another result is another step");
    }
}
