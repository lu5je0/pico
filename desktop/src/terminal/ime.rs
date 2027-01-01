//! Observe the two IME variables per pane without consuming libghostty's input.

use super::OscChunk;

const PREFIX: &[u8] = b"]1337;SetUserVar=ime_";

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Prefix(usize),
    Csi,
    SoftReset,
    Value(usize),
    St(usize),
}

#[derive(Default)]
pub(super) struct Ime {
    state: State,
    value: [u8; b"enabled=MQ==".len()],
    pub bypass: bool,
    english: bool,
}

impl Ime {
    // A language request is a one-shot event, never a setting to replay on focus.
    pub fn take_english(&mut self) -> bool {
        std::mem::take(&mut self.english)
    }

    pub fn feed(&mut self, chunk: OscChunk<'_>) {
        use State::*;
        // While bypassing the IME, also observe RIS (ESC c) and DECSTR
        // (ESC [ ! p), including an unfinished CSI at the end of a read.
        let reset = (self.bypass || self.english)
            && (chunk.bytes.ends_with(b"\x1b[")
                || memchr::memchr2(b'c', b'!', chunk.bytes).is_some());
        let mut bytes = if matches!(self.state, Idle) && !reset {
            chunk.from_osc
        } else {
            chunk.bytes
        };
        while !bytes.is_empty() {
            if matches!(self.state, Idle) {
                let Some(start) = memchr::memchr(27, bytes) else {
                    return;
                };
                bytes = &bytes[start..];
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
                    self.english = false;
                    Idle
                }
                (Prefix(i), c) if PREFIX[*i] == c => {
                    if i + 1 == PREFIX.len() {
                        Value(0)
                    } else {
                        Prefix(i + 1)
                    }
                }
                (Value(n), 27) => St(*n),
                (Value(n), 7) | (St(n), b'\\') => {
                    match &self.value[..*n] {
                        b"enabled=MA==" => {
                            self.bypass = true;
                            self.english = false;
                        }
                        b"enabled=MQ==" => self.bypass = false,
                        b"mode=ZW4=" if !self.bypass => self.english = true,
                        _ => {}
                    }
                    Idle
                }
                (Value(n), c) if *n < self.value.len() => {
                    self.value[*n] = c;
                    Value(*n + 1)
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
    const EN: &[u8] = b"\x1b]1337;SetUserVar=ime_mode=ZW4=\x07";

    #[test]
    fn english_request_follows_enable_at_every_split() {
        for end in [EN, b"\x1b]1337;SetUserVar=ime_mode=ZW4=\x1b\\"] {
            let data = [OFF, ON, end].concat();
            for cut in 0..data.len() {
                let mut ime = Ime::default();
                ime.feed(OscChunk::new(&data[..cut]));
                assert!(!ime.take_english());
                ime.feed(OscChunk::new(&data[cut..]));
                assert!(!ime.bypass && ime.take_english());
                assert!(!ime.take_english());
            }
        }
    }

    #[test]
    fn english_does_not_enable_ime_or_survive_a_reset() {
        let mut ime = Ime::default();
        ime.feed(OscChunk::new(&[OFF, EN].concat()));
        assert!(ime.bypass);
        ime.feed(OscChunk::new(ON));
        assert!(!ime.take_english());
        for cancel in [OFF, b"\x1bc", b"\x1b[!p"] {
            ime.feed(OscChunk::new(&[ON, EN, EN].concat()));
            for b in cancel {
                ime.feed(OscChunk::new(&[*b]));
            }
            assert!(!ime.take_english());
        }
        for invalid in ["ZW4", "ZW4==", "ZW4=other", "MQ==", "ZW4=\x1bX"] {
            let msg = format!("\x1b]1337;SetUserVar=ime_mode={invalid}\x07");
            ime.feed(OscChunk::new(msg.as_bytes()));
            assert!(!ime.take_english());
        }
    }

    #[test]
    fn complete_messages_only_at_every_split() {
        for (msg, off) in [(OFF, true), (ON, false)] {
            for i in 0..msg.len() {
                let mut a = Ime {
                    bypass: !off,
                    ..Default::default()
                };
                a.feed(OscChunk::new(&msg[..i]));
                assert_eq!(a.bypass, !off);
                a.feed(OscChunk::new(&msg[i..]));
                assert_eq!(a.bypass, off);
                a.feed(OscChunk::new(msg));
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
            a.feed(OscChunk::new(invalid));
            assert!(!a.bypass);
            a.feed(OscChunk::new(OFF));
            assert!(a.bypass);
            a.feed(OscChunk::new(ON));
            assert!(!a.bypass);
        }
    }

    #[test]
    fn colors_do_not_hide_split_ime_messages_or_resets() {
        let sgr = b"\x1b[1;36m0123456789\x1b[0m  \x1b[32mINFO\x1b[0m".as_slice();
        for msg in [OFF, ON, b"\x1bc", b"\x1b[!p"] {
            let off = msg == OFF;
            let data = [sgr, msg, sgr].concat();
            for cut in 0..=data.len() {
                let mut ime = Ime {
                    bypass: !off,
                    ..Default::default()
                };
                ime.feed(OscChunk::new(&data[..cut]));
                assert_eq!(
                    ime.bypass,
                    if cut < sgr.len() + msg.len() {
                        !off
                    } else {
                        off
                    }
                );
                ime.feed(OscChunk::new(&data[cut..]));
                assert_eq!(ime.bypass, off, "split at {cut} in {msg:?}");
            }
        }
    }

    #[test]
    fn last_value_wins_and_resets_are_pane_local() {
        let mut a = Ime::default();
        let mut b = Ime::default();
        for reset in [b"\x1bc".as_slice(), b"\x1b[!p"] {
            a.feed(OscChunk::new(&[OFF, ON, OFF].concat()));
            assert!(a.bypass);
            b.feed(OscChunk::new(b"\x1b[31mhello\x1b[0m"));
            assert!(!b.bypass);
            for byte in reset {
                a.feed(OscChunk::new(&[*byte]));
            }
            assert!(!a.bypass);
        }
    }
}
