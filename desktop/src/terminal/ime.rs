//! Observe OSC 1337 ime_enabled per pane. The original bytes still reach
//! libghostty. Keep only the state of a partial sequence across PTY reads.

const PREFIX: &[u8] = b"]1337;SetUserVar=ime_enabled=M";

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Prefix(usize),
    Csi,
    SoftReset,
    Value,
    Padding(bool),
    LastPadding(bool),
    End(bool),
    St(bool),
}

#[derive(Default)]
pub(super) struct Ime {
    state: State,
    pub bypass: bool,
}

impl Ime {
    pub fn feed(&mut self, mut bytes: &[u8]) {
        use State::*;
        while !bytes.is_empty() {
            if matches!(self.state, Idle) {
                // Avoid walking large images and text one byte at a time.
                if !bytes.contains(&27) {
                    return;
                }
                bytes = &bytes[bytes.iter().position(|&b| b == 27).unwrap()..];
            } else if matches!(self.state, St(_)) && bytes[0] != b'\\' {
                // Incomplete ST. The ESC may start the next sequence.
                self.state = Prefix(0);
            }
            let b = bytes[0];
            bytes = &bytes[1..];
            self.state = match (&self.state, b) {
                (Prefix(0), b'[') => Csi,
                (Csi, b'!') => SoftReset,
                (Prefix(0), b'c') | (SoftReset, b'p') => {
                    self.bypass = false;
                    Idle
                }
                (Prefix(i), c) if PREFIX[*i] == c => {
                    if i + 1 == PREFIX.len() {
                        Value
                    } else {
                        Prefix(i + 1)
                    }
                }
                // Only canonical Base64 for ASCII '0' (MA==) and '1' (MQ==).
                (Value, b'A' | b'Q') => Padding(b == b'A'),
                (Padding(off), b'=') => LastPadding(*off),
                (LastPadding(off), b'=') => End(*off),
                (End(off), 27) => St(*off),
                (End(off), 7) | (St(off), b'\\') => {
                    self.bypass = *off;
                    Idle
                }
                (_, 27) => Prefix(0),
                _ => Idle,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFF: &[u8] = b"\x1b]1337;SetUserVar=ime_enabled=MA==\x07";
    const ON: &[u8] = b"\x1b]1337;SetUserVar=ime_enabled=MQ==\x1b\\";

    #[test]
    fn complete_messages_only_at_every_split() {
        for (msg, off) in [(OFF, true), (ON, false)] {
            for i in 0..msg.len() {
                let mut a = Ime {
                    bypass: !off,
                    ..Default::default()
                };
                a.feed(&msg[..i]);
                assert_eq!(a.bypass, !off);
                a.feed(&msg[i..]);
                assert_eq!(a.bypass, off);
                a.feed(msg);
                assert_eq!(a.bypass, off);
            }
        }
    }

    #[test]
    fn invalid_messages_do_not_change_state_or_consume_next_escape() {
        let mut a = Ime::default();
        for invalid in [
            b"\x1b]1337;SetUserVar=tui-bridge=eyJtb2R1bGUiOiJpbWUiLCJtZXRob2QiOiJub3JtYWwifQ==\x07"
                .as_slice(),
            b"\x1b]1337;SetUserVar=other=MA==\x07",
            b"\x1b]1337;SetUserVar=IME_ENABLED=MA==\x07",
            b"\x1b]1337;SetUserVar=ime_enabled=MA==extra\x07",
            b"\x1b]1337;SetUserVar=ime_enabled=MA\x07",
            b"\x1b]1337;SetUserVar=ime_enabled=Mg==\x07",
            b"\x1b]1337;SetUserVar=ime_enabled=MA==",
        ] {
            a.feed(invalid);
            assert!(!a.bypass);
            a.feed(OFF);
            assert!(a.bypass);
            a.feed(ON);
            assert!(!a.bypass);
        }
    }

    #[test]
    fn last_value_wins_and_resets_are_pane_local() {
        let mut a = Ime::default();
        let mut b = Ime::default();
        for reset in [b"\x1bc".as_slice(), b"\x1b[!p"] {
            a.feed(&[OFF, ON, OFF].concat());
            assert!(a.bypass);
            b.feed(b"\x1b[31mhello\x1b[0m");
            assert!(!b.bypass);
            for byte in reset {
                a.feed(&[*byte]);
            }
            assert!(!a.bypass);
        }
    }
}
