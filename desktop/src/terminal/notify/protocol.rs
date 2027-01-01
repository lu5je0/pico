//! Kitty OSC 99. Each PTY owns its own decoder and unfinished notifications.
use super::OscChunk;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use std::collections::HashMap;

const PREFIX: &[u8] = b"\x1b]99;";
const MAX_FRAME: usize = 8192;
const MAX_MESSAGE: usize = 16 * 1024;

#[derive(Clone, Copy, Default, Debug)]
enum Occasion {
    #[default]
    Always,
    Unfocused,
    Invisible,
}

#[derive(Clone, Default, Debug)]
pub struct Message {
    pub id: String,
    pub title: String,
    pub body: String,
    pub silent: bool,
    pub urgency: Option<u8>,
    pub timeout: Option<i32>,
    pub no_focus: bool,
    pub report: bool,
    pub close_report: bool,
    occasion: Occasion,
}
impl Message {
    pub fn allowed(&self, focused: bool, visible: bool) -> bool {
        match self.occasion {
            Occasion::Always => true,
            Occasion::Unfocused => !focused,
            Occasion::Invisible => !focused && !visible,
        }
    }
}

#[derive(Debug)]
pub enum Command {
    Show(Message),
    Close(String),
    Alive(String),
    Query(String),
}

pub fn reply(id: &str, field: &str, data: &str) -> String {
    let id = if id.is_empty() { "0" } else { id };
    format!("\x1b]99;i={id}{field};{data}\x1b\\")
}

// A kitten can split a base64 stream in the middle of a UTF-8 character.
#[derive(Default)]
struct Pending {
    message: Message,
    title: Vec<u8>,
    body: Vec<u8>,
}

fn clean(bytes: Vec<u8>, multiline: bool) -> Option<String> {
    let mut text = String::from_utf8(bytes).ok()?;
    text.retain(|c| {
        (!c.is_control() || (multiline && c == '\n'))
            && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    });
    Some(text)
}

#[derive(Default)]
pub struct Decoder {
    frame: Vec<u8>,
    pending: HashMap<String, Pending>,
}

impl Decoder {
    // Observe bytes without removing or rewriting any input for libghostty.
    pub fn feed(&mut self, chunk: OscChunk<'_>, mut emit: impl FnMut(Command)) {
        let mut data = if self.frame.is_empty() {
            chunk.from_osc
        } else {
            chunk.bytes
        };
        while !data.is_empty() {
            if self.frame.is_empty() {
                let Some(start) = memchr::memchr(27, data) else {
                    break;
                };
                data = &data[start..];
            }
            let b = data[0];
            data = &data[1..];
            let n = self.frame.len();
            if n < PREFIX.len() {
                if b == PREFIX[n] {
                    self.frame.push(b);
                } else {
                    self.frame.clear();
                    if b == 27 {
                        self.frame.push(b);
                    }
                }
            } else if b == 7 || (b == b'\\' && self.frame.last() == Some(&27)) {
                if b == b'\\' {
                    self.frame.pop();
                }
                if let Some(cmd) = parse(&self.frame[PREFIX.len()..], &mut self.pending) {
                    emit(cmd);
                }
                self.frame.clear();
            } else if self.frame.last() == Some(&27) || matches!(b, 0x18 | 0x1a) || n >= MAX_FRAME {
                let restart = self.frame.last() == Some(&27) && b == b']';
                self.frame.clear();
                if restart {
                    self.frame.extend_from_slice(b"\x1b]");
                } else if b == 27 {
                    self.frame.push(27);
                }
            } else {
                self.frame.push(b);
            }
        }
    }
}

fn decode(bytes: &[u8]) -> Option<Vec<u8>> {
    STANDARD
        .decode(bytes)
        .or_else(|_| STANDARD_NO_PAD.decode(bytes))
        .ok()
}

fn parse(frame: &[u8], pending: &mut HashMap<String, Pending>) -> Option<Command> {
    let split = frame.iter().position(|&b| b == b';')?;
    let metadata = std::str::from_utf8(&frame[..split]).ok()?;
    let payload = &frame[split + 1..];
    let fields = metadata.split(':').filter_map(|f| f.split_once('='));
    let get = |key| fields.clone().find_map(|(k, v)| (k == key).then_some(v));
    let id = get("i").unwrap_or("");
    // IDs can be sent back as input to a shell. Never echo arbitrary metadata.
    if id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-+.".contains(&b))
    {
        return None;
    }
    let kind = get("p").unwrap_or("title");
    match kind {
        "?" => return Some(Command::Query(id.into())),
        "alive" => return Some(Command::Alive(id.into())),
        "close" => {
            if id.is_empty() {
                return None;
            }
            pending.remove(id);
            return Some(Command::Close(id.into()));
        }
        _ => {}
    }
    let mut part = pending.remove(id).unwrap_or_default();
    let msg = &mut part.message;
    for (key, value) in fields.clone() {
        match key {
            "o" => {
                msg.occasion = match value {
                    "unfocused" => Occasion::Unfocused,
                    "invisible" => Occasion::Invisible,
                    _ => Occasion::Always,
                }
            }
            "a" => {
                for action in value.split(',') {
                    match action {
                        "report" => msg.report = true,
                        "-report" => msg.report = false,
                        "-focus" => msg.no_focus = true,
                        "focus" => msg.no_focus = false,
                        _ => {}
                    }
                }
            }
            "u" => msg.urgency = value.parse().ok().filter(|u| *u <= 2),
            "w" => msg.timeout = value.parse().ok().filter(|w| *w >= 0),
            "s" => msg.silent = decode(value.as_bytes()).as_deref() == Some(b"silent"),
            "c" => msg.close_report = value == "1",
            _ => {}
        }
    }
    if matches!(kind, "title" | "body") {
        let decoded;
        let text = if get("e") == Some("1") {
            decoded = decode(payload)?;
            decoded.as_slice()
        } else {
            payload
        };
        if part.title.len() + part.body.len() + text.len() > MAX_MESSAGE {
            return None;
        }
        let dest = if kind == "body" {
            &mut part.body
        } else {
            &mut part.title
        };
        dest.extend_from_slice(text);
    }
    if get("d") == Some("0") {
        if pending.len() < 16 {
            pending.insert(id.into(), part);
        }
        return None;
    }
    let mut msg = part.message;
    msg.title = clean(part.title, false)?;
    msg.body = clean(part.body, true)?;
    if msg.title.is_empty() {
        msg.title = std::mem::take(&mut msg.body);
    }
    if msg.title.is_empty() {
        return None;
    }
    msg.id = id.into();
    Some(Command::Show(msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_and_ime_share_the_first_osc_but_keep_their_own_partial_frames() {
        use crate::terminal::ime::Ime;

        let log = "\x1b[36m[终端测试]\x1b[0m [INFO] ]99;;ignored\x07".as_bytes();
        assert!(OscChunk::new(log).from_osc.is_empty());
        let input = [
            log,
            b"\x1b]1337;SetUserVar=ime_enabled=MA==\x07",
            log,
            b"\x1b]99;;build [ok]\x1b\\",
            log,
        ]
        .concat();
        for cut in 0..=input.len() {
            let mut ime = Ime::default();
            let mut decoder = Decoder::default();
            let mut events = Vec::new();
            for bytes in [&input[..cut], &input[cut..]] {
                let chunk = OscChunk::new(bytes);
                decoder.feed(chunk, |cmd| events.push(cmd));
                ime.feed(chunk);
            }
            assert!(ime.bypass, "split {cut}");
            assert!(matches!(&events[..], [Command::Show(m)] if m.title == "build [ok]"));
            // A reset before the next OSC must still reach a bypassed IME.
            ime.feed(OscChunk::new(b"\x1b[!p\x1b]99;;next\x07"));
            assert!(!ime.bypass);
        }
    }

    #[test]
    fn osc99_is_invisible_and_does_not_swallow_neighboring_text_or_da1() {
        use crate::terminal::vt::Terminal;
        let mut vt = Terminal::new(80, 24);
        let mut decoder = Decoder::default();
        let mut commands = Vec::new();
        let mut replies = Vec::new();
        for byte in b"A\x1b]99;;notify\x1b\\B\x1b]99;i=test:p=?;\x07\x1b[cC" {
            decoder.feed(OscChunk::new(&[*byte]), |cmd| commands.push(cmd));
            replies.extend(vt.write(&[*byte]));
        }
        assert!(
            matches!(&commands[..], [Command::Show(m),Command::Query(q)] if m.title == "notify" && q == "test")
        );
        assert_eq!(vt.frame().cursor.map(|(x, y, _)| (x, y)), Some((3, 0)));
        assert_eq!(replies, Terminal::new(80, 24).write(b"\x1b[c"));
        assert!(!replies.is_empty());
    }

    #[test]
    fn split_every_byte_interleaved_ids_and_both_terminators() {
        let input =
            "x\x1b[0m\x1b]99;i=a:d=0;编译\x1b\\\x1b]99;;hello\x07\x1b]99;i=a:p=body;成功;ok\x1b\\";
        for split in 0..=input.len() {
            let mut decoder = Decoder::default();
            let mut events = Vec::new();
            for chunk in [&input.as_bytes()[..split], &input.as_bytes()[split..]] {
                decoder.feed(OscChunk::new(chunk), |cmd| events.push(cmd));
            }
            let [Command::Show(first), Command::Show(second)] = events.as_slice() else {
                panic!("{split}: {events:?}")
            };
            assert_eq!(first.title, "hello");
            assert_eq!(
                (&second.id, &second.title, &second.body),
                (&"a".into(), &"编译".into(), &"成功;ok".into())
            );
        }
    }

    #[test]
    fn kitten_notify_metadata_and_encoded_unicode() {
        let mut decoder = Decoder::default();
        let mut events = Vec::new();
        let data = format!(
            "\x1b]99;i=x:d=0:c=1:a=report,-focus:o=unfocused:s=c2lsZW50;\x07\
            \x1b]99;i=x:d=0:e=1;{}\x07\x1b]99;i=x:d=0:e=1;{}\x07\
            \x1b]99;i=x:d=0:p=icon:e=1;AQID\x07\x1b]99;i=x;\x07",
            STANDARD.encode(&"终".as_bytes()[..1]),
            STANDARD.encode(&"终".as_bytes()[1..])
        );
        for b in data.as_bytes() {
            decoder.feed(OscChunk::new(&[*b]), |cmd| events.push(cmd));
        }
        let [Command::Show(m)] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(m.title, "终");
        assert!(m.report && m.no_focus && m.close_report && m.silent);
        assert!(!m.allowed(true, true) && m.allowed(false, true));
    }

    #[test]
    fn limits_cancellation_unsafe_ids_and_query() {
        let mut d = Decoder::default();
        let mut events = Vec::new();
        let data = format!(
            "\x1b]99;;{}\x07\x1b]99;i=bad$cmd:p=?;\x07\x1b]99;;cancel\x18\
            \x1b]99;i=a:d=0;title\x07\x1b]99;i=a:p=close;\x07\x1b]99;i=a;\x07\
            \x1b]99;i=q:p=?;\x1b\\\x1b]99;i=q:p=alive;\x07\x1b]99;o=invisible:p=body;body\x07",
            "x".repeat(9000)
        );
        d.feed(OscChunk::new(data.as_bytes()), |cmd| events.push(cmd));
        let [
            Command::Close(a),
            Command::Query(q),
            Command::Alive(_),
            Command::Show(m),
        ] = events.as_slice()
        else {
            panic!("{events:?}")
        };
        assert_eq!(a, "a");
        assert_eq!(reply(q, ":p=?", "p=title"), "\x1b]99;i=q:p=?;p=title\x1b\\");
        assert_eq!(reply("", "", ""), "\x1b]99;i=0;\x1b\\");
        assert_eq!(m.title, "body");
        assert!(!m.allowed(false, true) && m.allowed(false, false));
    }
}
