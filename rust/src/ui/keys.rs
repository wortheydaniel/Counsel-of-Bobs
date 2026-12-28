//! Turns the bytes a terminal sends into keys.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    /// With Ctrl held, such as `c`.
    Ctrl(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// Pasted text comes in one piece, so nothing in it acts as a key.
    Paste(String),
    /// Column and row, from 0.
    Click(usize, usize),
    MiddleClick,
    RightClick,
    WheelUp,
    WheelDown,
}

const PASTE: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
/// Cap on an unterminated bracketed paste so a lost end marker can't buffer indefinitely.
const MAX_PASTE: usize = 1 << 20;

/// Keeps what's incomplete until the rest arrives.
#[derive(Default)]
pub struct Decoder(Vec<u8>);

impl Decoder {
    pub fn add(&mut self, bytes: &[u8]) -> Vec<Key> {
        self.0.extend(bytes);
        let mut keys = Vec::new();
        while let Some((key, used)) = self.next() {
            self.0.drain(..used);
            keys.extend(key);
        }
        keys
    }

    pub fn is_waiting(&self) -> bool {
        !self.0.is_empty()
    }

    /// Nothing more came for a moment, so a lone Esc really was one.
    pub fn flush(&mut self) -> Vec<Key> {
        if self.0.starts_with(PASTE) {
            return Vec::new(); // the rest of a paste can take a while
        }
        let was_esc = self.0 == b"\x1b";
        self.0.clear();
        if was_esc { vec![Key::Esc] } else { Vec::new() }
    }

    /// The next key and how many bytes it took, or None if it isn't all there yet.
    fn next(&self) -> Option<(Option<Key>, usize)> {
        let bytes = self.0.as_slice();
        let first = *bytes.first()?;
        if bytes.starts_with(PASTE) {
            let end = bytes.windows(PASTE_END.len()).position(|w| w == PASTE_END);
            let end = end.or((bytes.len() > MAX_PASTE).then_some(bytes.len()))?;
            let text = String::from_utf8_lossy(&bytes[PASTE.len()..end]).replace("\r\n", "\n").replace('\r', "\n");
            return Some((Some(Key::Paste(text)), (end + PASTE_END.len()).min(bytes.len())));
        }
        let key = match first {
            b'\r' | b'\n' => Key::Enter,
            b'\t' => Key::Tab,
            0x7f | 0x08 => Key::Backspace,
            0x1b => return self.escape(),
            1..=26 => Key::Ctrl((first - 1 + b'a') as char),
            0..=31 => return Some((None, 1)),
            _ => {
                let len = match first {
                    0..=0x7f => 1,
                    0xc2..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf4 => 4,
                    _ => return Some((None, 1)),
                };
                let text = std::str::from_utf8(bytes.get(..len)?);
                return Some(text.map_or((None, 1), |t| (t.chars().next().map(Key::Char), len)));
            }
        };
        Some((Some(key), 1))
    }

    fn escape(&self) -> Option<(Option<Key>, usize)> {
        let bytes = self.0.as_slice();
        match bytes.get(1)? {
            b'O' => Some((letter(*bytes.get(2)?), 3)),
            b'[' => {
                let len = 2 + bytes[2..].iter().position(|b| (0x40..=0x7e).contains(b))?;
                let (body, last) = (&bytes[2..len], bytes[len]);
                let key = match last {
                    b'M' | b'm' if body.first() == Some(&b'<') => mouse(&body[1..], last == b'M'),
                    b'~' => match body.split(|b| *b == b';').next() {
                        Some(b"1" | b"7") => Some(Key::Home),
                        Some(b"4" | b"8") => Some(Key::End),
                        Some(b"3") => Some(Key::Delete),
                        Some(b"5") => Some(Key::PageUp),
                        Some(b"6") => Some(Key::PageDown),
                        _ => None,
                    },
                    last => letter(last),
                };
                Some((key, len + 1))
            }
            0x1b => Some((Some(Key::Esc), 1)),
            _ => Some((None, 2)), // Alt with a key
        }
    }
}

fn letter(b: u8) -> Option<Key> {
    Some(match b {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'Z' => Key::BackTab,
        _ => return None,
    })
}

fn mouse(body: &[u8], pressed: bool) -> Option<Key> {
    let mut parts = std::str::from_utf8(body).ok()?.split(';').map(|p| p.parse::<usize>().ok());
    let (button, x, y) = (parts.next()??, parts.next()??, parts.next()??);
    match button {
        64 => Some(Key::WheelUp),
        65 => Some(Key::WheelDown),
        0 if pressed => Some(Key::Click(x.checked_sub(1)?, y.checked_sub(1)?)),
        1 if pressed => Some(Key::MiddleClick),
        2 if pressed => Some(Key::RightClick),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_come_out_however_the_bytes_are_split() {
        let bytes =
            "aé日\r\t\x7f\x03\x1b[A\x1bOB\x1b[5~\x1b[3~\x1b[1;5C\x1b[<64;3;4M\x1b[<0;3;4M\x1b[<0;3;4m\x1b[<2;3;4M\x1b[<2;3;4m\x16\x1b[200~x\r\ny\x1b[A\x1b[201~z"
                .as_bytes();
        let want = [
            Key::Char('a'),
            Key::Char('é'),
            Key::Char('日'),
            Key::Enter,
            Key::Tab,
            Key::Backspace,
            Key::Ctrl('c'),
            Key::Up,
            Key::Down,
            Key::PageUp,
            Key::Delete,
            Key::Right,
            Key::WheelUp,
            Key::Click(2, 3),
            Key::RightClick,
            Key::Ctrl('v'),
            Key::Paste("x\ny\x1b[A".into()),
            Key::Char('z'),
        ];
        for size in 1..=bytes.len() {
            let mut decoder = Decoder::default();
            let keys: Vec<_> = bytes.chunks(size).flat_map(|c| decoder.add(c)).collect();
            assert_eq!(keys, want, "in pieces of {size}");
            assert!(!decoder.is_waiting());
        }
    }

    #[test]
    fn a_lone_esc_needs_a_moment() {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.add(b"\x1b"), []);
        assert!(decoder.is_waiting());
        assert_eq!(decoder.flush(), [Key::Esc]);
        assert!(!decoder.is_waiting());
        assert_eq!(decoder.add(b"\xff\xfe\x00a"), [Key::Char('a')]);
    }
}
