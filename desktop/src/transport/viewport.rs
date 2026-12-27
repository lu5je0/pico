//! Decode the opt-in resize notice on an interactive Relay Server >= 1.3.1.
//! Unknown controls, malformed notices and unrelated bytes stay byte-for-byte
//! intact. Keep only a possible prefix across reads, never an entire OSC.
use super::Event;
use anyhow::Result;

const PREFIX: &[u8] = b"\x1b]777;PawSSH;size;";
const MAX_PAYLOAD: usize = b"512;512;1".len();

#[derive(Default)]
pub(super) struct Decoder {
    pending: Vec<u8>,
}

enum Notice {
    Partial,
    Complete(Event),
    Invalid,
}

fn notice(sequence: &[u8]) -> Notice {
    if sequence.len() <= PREFIX.len() {
        return if PREFIX.starts_with(sequence) {
            Notice::Partial
        } else {
            Notice::Invalid
        };
    }
    let Some(body) = sequence.strip_prefix(PREFIX) else {
        return Notice::Invalid;
    };
    if body.len() > MAX_PAYLOAD + 1 {
        return Notice::Invalid;
    }
    let mut rest = body;
    let mut dimensions = [0u16; 2];
    for value in &mut dimensions {
        if rest.first() == Some(&b'0') {
            return Notice::Invalid;
        }
        while let Some(&digit) = rest.first().filter(|d| d.is_ascii_digit()) {
            *value = *value * 10 + u16::from(digit - b'0');
            if *value > 512 {
                return Notice::Invalid;
            }
            rest = &rest[1..];
        }
        if rest.is_empty() {
            return Notice::Partial;
        }
        if *value == 0 || rest[0] != b';' {
            return Notice::Invalid;
        }
        rest = &rest[1..];
    }
    match rest {
        [] | [b'0' | b'1'] => Notice::Partial,
        [owner @ (b'0' | b'1'), 7] => Notice::Complete(Event::Viewport {
            cols: dimensions[0],
            rows: dimensions[1],
            owner: *owner == b'1',
        }),
        _ => Notice::Invalid,
    }
}

impl Decoder {
    pub(super) fn lone_escape(&self) -> bool {
        self.pending == b"\x1b"
    }

    pub(super) fn flush(&mut self, emit: impl FnOnce(Event) -> Result<()>) -> Result<()> {
        if !self.pending.is_empty() {
            emit(Event::Data(std::mem::take(&mut self.pending)))?;
        }
        Ok(())
    }

    pub(super) fn feed(
        &mut self,
        bytes: &[u8],
        mut emit: impl FnMut(Event) -> Result<()>,
    ) -> Result<()> {
        if self.pending.is_empty() && !bytes.contains(&0x1b) {
            return emit(Event::Data(bytes.to_vec()));
        }
        let mut out = Vec::with_capacity(bytes.len() + self.pending.len());
        for &b in bytes {
            if b == 0x1b {
                out.extend_from_slice(&self.pending);
                self.pending.clear();
                self.pending.push(b);
            } else if self.pending.is_empty() {
                out.push(b);
            } else {
                self.pending.push(b);
                match notice(&self.pending) {
                    Notice::Partial => {}
                    Notice::Invalid => {
                        out.extend_from_slice(&self.pending);
                        self.pending.clear();
                    }
                    Notice::Complete(event) => {
                        self.pending.clear();
                        if !out.is_empty() {
                            emit(Event::Data(std::mem::take(&mut out)))?;
                        }
                        emit(event)?;
                    }
                }
            }
        }
        if !out.is_empty() {
            emit(Event::Data(out))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(chunks: &[&[u8]]) -> (Vec<u8>, Vec<(usize, u16, u16, bool)>) {
        let mut decoder = Decoder::default();
        let mut data = Vec::new();
        let mut events = Vec::new();
        let mut capture = |event| {
            match event {
                Event::Data(bytes) => data.extend(bytes),
                Event::Viewport { cols, rows, owner } => {
                    events.push((data.len(), cols, rows, owner))
                }
                _ => panic!("unexpected event"),
            }
            Ok(())
        };
        for chunk in chunks {
            decoder.feed(chunk, &mut capture).unwrap();
            assert!(decoder.pending.len() <= PREFIX.len() + MAX_PAYLOAD);
        }
        decoder.flush(capture).unwrap();
        (data, events)
    }

    #[test]
    fn fragmented_notices_preserve_stream_order() {
        let sample = b"pre\x1b]777;PawSSH;size;80;24;1\x07x\x1b]777;PawSSH;size;512;1;0\x07post";
        let expected = (
            b"prexpost".to_vec(),
            vec![(3, 80, 24, true), (4, 512, 1, false)],
        );
        for at in 0..=sample.len() {
            assert_eq!(decode(&[&sample[..at], &sample[at..]]), expected);
        }
        assert_eq!(decode(&sample.chunks(1).collect::<Vec<_>>()), expected);
    }

    #[test]
    fn malformed_osc_and_other_escapes_round_trip() {
        for payload in [
            "0;10;1", "1;0;1", "001;3;1", "513;24;1", "1;513;0", "16;16;2", "2;2;1;", "-2;4;1",
            "1;2;00", "1;2;",
        ] {
            let bad = format!("\x1b[31m\x1b]777;PawSSH;size;{payload}\x07\x1b[0m\x1b]2;title\x07");
            let full = format!("{bad}\x1b]777;PawSSH;size;42;35;1\x07");
            assert_eq!(
                decode(&[full.as_bytes()]),
                (bad.as_bytes().to_vec(), vec![(bad.len(), 42, 35, true)])
            );
        }
        let broken = b"\x1b]777;PawSSH;size;2;\x1b[8m\x1b";
        assert_eq!(decode(&[broken]), (broken.to_vec(), vec![]));
        let mut decoder = Decoder::default();
        decoder.feed(b"\x1b[H\x1b[2J", |_| Ok(())).unwrap();
        assert!(decoder.pending.is_empty());
    }
}
