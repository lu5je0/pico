//! Recognize the two OSC 1337 tui-bridge messages used by Neovim.
//! The original stream still goes to libghostty, including unrelated OSCs.
use base64::{Engine, engine::general_purpose::STANDARD};

const PREFIX: &[u8] = b"\x1b]1337;SetUserVar=tui-bridge=";
const LIMIT: usize = 512;

#[derive(Default)]
pub(super) struct Ime {
    pending: Vec<u8>,
    pub bypass: bool,
}

impl Ime {
    pub fn feed(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if self.pending.is_empty() {
                // Avoid copying text and large graphics payloads.
                if !bytes.contains(&27) {
                    return;
                }
                let pos = bytes.iter().position(|&b| b == 27).unwrap();
                bytes = &bytes[pos..];
                let n = PREFIX.len().min(bytes.len());
                if bytes[..n] != PREFIX[..n] {
                    bytes = &bytes[1..];
                    continue;
                }
                self.pending.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
                continue;
            }
            let b = bytes[0];
            if self.pending.len() >= PREFIX.len()
                && (b == 7 || (b == b'\\' && self.pending.last() == Some(&27)))
            {
                let end = self.pending.len() - usize::from(b == b'\\');
                if let Some(mode) = decode(&self.pending[PREFIX.len()..end]) {
                    self.bypass = mode;
                }
                self.pending.clear();
            } else if self.pending.len() < LIMIT
                && (PREFIX.get(self.pending.len()).is_some_and(|c| *c == b)
                    || (self.pending.len() >= PREFIX.len()
                        && (b == 27 || b.is_ascii_graphic())
                        && self.pending.last() != Some(&27)))
            {
                self.pending.push(b);
            } else {
                self.pending.clear();
                continue;
            }
            bytes = &bytes[1..];
        }
    }
}

fn decode(data: &[u8]) -> Option<bool> {
    let body = STANDARD.decode(data).ok()?;
    let msg: serde_json::Value = serde_json::from_slice(&body).ok()?;
    if msg["module"] != "ime" {
        return None;
    }
    match msg["method"].as_str()? {
        "normal" => Some(true),
        "insert" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn message(method: &str) -> Vec<u8> {
        let json = format!(r#"{{"id":1,"module":"ime","method":"{method}","params":{{}}}}"#);
        [PREFIX, STANDARD.encode(json).as_bytes()].concat()
    }
    #[test]
    fn split_osc_and_isolation() {
        let mut a = Ime::default();
        let mut b = Ime::default();
        for byte in message("normal") {
            a.feed(&[byte]);
        }
        assert!(!a.bypass);
        a.feed(b"\x07");
        assert!(a.bypass);
        b.feed(b"\x1b]2;title\x07");
        assert!(!b.bypass);
        a.feed(&message("invalid"));
        a.feed(b"\x07");
        assert!(a.bypass);
        a.feed(&message("insert"));
        a.feed(b"\x1b");
        a.feed(b"\\");
        assert!(!a.bypass);
    }
    #[test]
    fn malformed_input_cannot_consume_next_request() {
        let mut a = Ime::default();
        a.feed(PREFIX);
        a.feed(&[b'a'; LIMIT + 1]);
        a.feed(b"\x1b[32m\x1b]");
        a.feed(&message("normal"));
        a.feed(b"\x07");
        assert!(a.bypass);
    }
}
