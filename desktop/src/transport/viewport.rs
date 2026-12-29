//! Translate the shared wire decoder's borrowed ranges into owned events for
//! the desktop worker. The only persistent state is a possible record prefix.
use super::Event;
use anyhow::Result;
use pico_core::viewport::{self, Step};

#[derive(Default)]
pub(super) struct Decoder {
    pending: Vec<u8>,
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
        mut bytes: &[u8],
        mut emit: impl FnMut(Event) -> Result<()>,
    ) -> Result<()> {
        while !bytes.is_empty() {
            match viewport::next(&self.pending, bytes, viewport::MAX_ROWS) {
                Step::Pending => {
                    self.pending.extend_from_slice(bytes);
                    break;
                }
                Step::Data(n) => {
                    let mut out = Vec::with_capacity(self.pending.len() + n);
                    out.extend_from_slice(&self.pending);
                    self.pending.clear();
                    out.extend_from_slice(&bytes[..n]);
                    bytes = &bytes[n..];
                    emit(Event::Data(out))?;
                }
                Step::Resize {
                    consumed,
                    cols,
                    rows,
                    owner,
                    grouped,
                } => {
                    self.pending.clear();
                    bytes = &bytes[consumed..];
                    emit(Event::Viewport {
                        cols,
                        rows,
                        owner,
                        grouped,
                    })?;
                }
            }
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
                Event::Viewport {
                    cols, rows, owner, ..
                } => events.push((data.len(), cols, rows, owner)),
                _ => panic!("unexpected event"),
            }
            Ok(())
        };
        for chunk in chunks {
            decoder.feed(chunk, &mut capture).unwrap();
            assert!(decoder.pending.len() <= viewport::MAX_PENDING);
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
