use std::time::{Duration, Instant};

type Key = (u16, char, u16);
const START: &str = "[200~";
const END: &str = "[201~";
const MAX_PASTE_BYTES: usize = 256 * 1024;

#[derive(Default)]
pub(super) struct Paste {
    collecting: bool,
    cancelled: bool,
    cr: bool,
    text: String,
    escape: Option<Instant>,
    suffix: Vec<Key>,
    expired: bool,
}

pub(super) enum Action {
    Key(Key),
    Keys(Vec<Key>),
    Wait,
    Insert(String),
}

impl Paste {
    pub fn timeout(&self) -> u32 {
        if self.expired || !self.suffix.is_empty() {
            return u32::MAX;
        }
        self.escape.map_or(u32::MAX, |start| {
            Duration::from_millis(35)
                .saturating_sub(start.elapsed())
                .as_millis()
                .max(1) as u32
        })
    }

    pub fn expire(&mut self) -> Action {
        // Keep recognizing a delayed opening marker even if we have already
        // delivered a standalone Escape to the editor.
        self.expired = true;
        if self.collecting {
            self.cancelled = true;
            Action::Wait
        } else {
            Action::Key((0x1b, '\x1b', 1))
        }
    }

    fn replay(&mut self) -> Action {
        let mut keys = Vec::new();
        if !self.expired {
            keys.push((0x1b, '\x1b', 1));
        }
        keys.append(&mut self.suffix);
        Action::Keys(keys)
    }

    pub fn key(&mut self, input: Key) -> Action {
        let (_, c, count) = input;
        if self.escape.is_some() {
            self.suffix.push(input);
            let marker = if self.collecting { END } else { START };
            let matches = self
                .suffix
                .iter()
                .map(|(_, c, _)| *c)
                .zip(marker.chars())
                .all(|(a, b)| a == b);
            if matches && self.suffix.len() < marker.len() {
                return Action::Wait;
            }
            if matches {
                self.escape = None;
                self.suffix.clear();
                if self.collecting {
                    self.collecting = false;
                    let text = std::mem::take(&mut self.text);
                    return if self.cancelled || text.is_empty() {
                        Action::Wait
                    } else {
                        Action::Insert(text)
                    };
                }
                self.collecting = true;
                self.cancelled = false;
                self.cr = false;
                return Action::Wait;
            }
            if self.collecting {
                self.escape = None;
                // Strip the ESC itself. Printable payload remains literal.
                for (_, part, n) in std::mem::take(&mut self.suffix) {
                    self.store(part, n);
                }
                return Action::Wait;
            }
            // ConPTY passes bracketed-paste delimiters to console apps only
            // with VT input enabled. Decode its navigation sequences too.
            if !self.expired
                && matches!(self.suffix[0].1, '[' | 'O')
                && self.suffix.len() <= 32
                && self
                    .suffix
                    .iter()
                    .skip(1)
                    .all(|(_, c, _)| (' '..='~').contains(c))
            {
                let final_byte = self.suffix.len() > 1 && ('@'..='~').contains(&c);
                if !final_byte {
                    return Action::Wait;
                }
                self.escape = None;
                let sequence: String = self.suffix.drain(..).map(|(_, c, _)| c).collect();
                return vt_key(&sequence).map_or(Action::Wait, Action::Key);
            }
            self.escape = None;
            return self.replay();
        }
        if c == '\x1b' {
            self.escape = Some(Instant::now());
            self.expired = false;
            return Action::Wait;
        }
        if self.collecting {
            self.store(c, count);
            return Action::Wait;
        }
        Action::Key(input)
    }

    fn store(&mut self, c: char, count: u16) {
        if c == '\x03' {
            self.cancelled = true;
        }
        if self.cancelled {
            return;
        }
        for _ in 0..count {
            match c {
                '\r' => self.text.push('\n'),
                '\n' if self.cr => {}
                '\t' | '\n' => self.text.push(c),
                c if !c.is_control() => self.text.push(c),
                _ => {}
            }
            self.cr = c == '\r';
            if self.text.len() > MAX_PASTE_BYTES {
                self.cancelled = true;
                self.text.clear();
                break;
            }
        }
    }
}

fn vt_key(sequence: &str) -> Option<Key> {
    let key = match sequence {
        "[1~" | "[7~" => 0x24,
        "[4~" | "[8~" => 0x23,
        "[3~" => 0x2e,
        "[5~" => 0x21,
        "[6~" => 0x22,
        "[Z" => return Some((0x09, '\t', 1)),
        _ => match sequence.as_bytes().last()? {
            b'A' => 0x26,
            b'B' => 0x28,
            b'C' => 0x27,
            b'D' => 0x25,
            b'F' => 0x23,
            b'H' => 0x24,
            _ => return None,
        },
    };
    Some((key, '\0', 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracketed_paste_is_one_literal_edit() {
        let feed = |state: &mut Paste, data: &str| {
            let mut result = String::new();
            for c in data.chars() {
                if let Action::Insert(s) = state.key((0, c, 1)) {
                    result.push_str(&s);
                }
            }
            result
        };
        let mut state = Paste::default();
        assert_eq!(feed(&mut state, "\x1b[200~中\r\n\t文\x00\x07\n"), "");
        assert_eq!(feed(&mut state, "\x1b[201~"), "中\n\t文\n");
        assert_eq!(feed(&mut state, "\x1b[200~echo bad\x03\r\n\x1b[201~"), "");
        assert_eq!(feed(&mut state, "\x1b[200~ok\x1b[201~"), "ok");
        assert!(matches!(state.key((0, '\x1b', 1)), Action::Wait));
        assert!(matches!(state.expire(), Action::Key(_)));
        assert_eq!(feed(&mut state, "[200~late\r\n\x1b[201~"), "late\n");
        assert!(matches!(state.key((0, '\x1b', 1)), Action::Wait));
        assert!(matches!(state.key((0, '[', 1)), Action::Wait));
        assert!(matches!(
            state.key((0, 'C', 1)),
            Action::Key((0x27, '\0', 1))
        ));
    }
}
