use super::{BAD, REMOTE_END, Result};
pub const MARK: &[u8] = b"**\x18B";
pub const MAX_MARK: usize = 18;
pub const ZRQINIT: u8 = 0;
pub const ZRINIT: u8 = 1;
pub const ZACK: u8 = 3;
pub const ZFILE: u8 = 4;
pub const ZSKIP: u8 = 5;
pub const ZFIN: u8 = 8;
pub const ZRPOS: u8 = 9;
pub const ZDATA: u8 = 10;
pub const ZEOF: u8 = 11;
pub const FLAGS: u32 = 0x63000000; // CANFDX, CANOVIO, CANFC32, ESCCTL
const ZDLE: u8 = 24;
pub const END: u8 = b'h';
pub const MORE: u8 = b'i';
pub const QUERY: u8 = b'j';
pub const WAIT: u8 = b'k';

fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in bytes {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}
fn verify(bytes: &[u8], wide: bool) -> Result<&[u8]> {
    let len = bytes
        .len()
        .checked_sub(if wide { 4 } else { 2 })
        .ok_or(BAD)?;
    let (data, sum) = bytes.split_at(len);
    if if wide {
        crc32fast::hash(data).to_le_bytes() != sum
    } else {
        crc16(data).to_be_bytes() != sum
    } {
        return Err("ZMODEM 校验失败");
    }
    Ok(data)
}
fn hex_header(s: &[u8]) -> Result<(u8, u32)> {
    if s.len() != 14 || !s.iter().all(u8::is_ascii_hexdigit) {
        return Err(BAD);
    }
    let mut bytes = [0u8; 7];
    for (dst, pair) in bytes.iter_mut().zip(s.chunks_exact(2)) {
        *dst =
            u8::from_str_radix(std::str::from_utf8(pair).map_err(|_| BAD)?, 16).map_err(|_| BAD)?;
    }
    header(verify(&bytes, false)?)
}
fn header(raw: &[u8]) -> Result<(u8, u32)> {
    Ok((
        *raw.first().ok_or(BAD)?,
        u32::from_le_bytes(raw[1..].try_into().map_err(|_| BAD)?),
    ))
}
pub fn marker(s: &[u8]) -> Option<u8> {
    match hex_header(s.strip_prefix(MARK)?).ok()? {
        (ZRQINIT, 0) => Some(b'S'),
        (ZRINIT, _) => Some(b'R'),
        _ => None,
    }
}
pub fn hex(kind: u8, pos: u32) -> Vec<u8> {
    let mut raw = vec![kind];
    raw.extend(pos.to_le_bytes());
    raw.extend(crc16(&raw).to_be_bytes());
    let mut out = MARK.to_vec();
    for c in raw {
        out.extend(format!("{c:02x}").bytes())
    }
    out.extend(b"\r\x8a");
    if kind != ZFIN && kind != ZACK {
        out.push(17);
    }
    out
}
fn escape(out: &mut Vec<u8>, data: &[u8]) {
    for &c in data {
        if c & 0x60 == 0 {
            out.extend([ZDLE, c ^ 64]);
        } else {
            out.push(c);
        }
    }
}
pub fn binary(out: &mut Vec<u8>, kind: u8, pos: u32) {
    out.extend(b"*\x18A");
    let mut raw = vec![kind];
    raw.extend(pos.to_le_bytes());
    raw.extend(crc16(&raw).to_be_bytes());
    escape(out, &raw);
}
pub fn packet(out: &mut Vec<u8>, mut bytes: Vec<u8>, end: u8) {
    escape(out, &bytes);
    out.extend([ZDLE, end]);
    bytes.push(end);
    escape(out, &crc16(&bytes).to_be_bytes());
    if end == WAIT {
        out.push(17)
    }
}
#[derive(Default)]
enum Decode {
    #[default]
    Seek,
    Pad,
    Type,
    Hex,
    Binary,
    Data,
    Sum,
}
#[derive(Default)]
pub struct Decoder {
    state: Decode,
    wide: bool,
    escaped: bool,
    buffer: Vec<u8>,
    remaining: usize,
    garbage: usize,
    can: u8,
}
pub enum Frame {
    Header(u8, u32),
    Packet(Vec<u8>, u8),
}
impl Decoder {
    pub fn data(&mut self) {
        self.state = Decode::Data;
    }
    pub fn byte(&mut self, b: u8) -> Result<Option<Frame>> {
        use Decode::*;
        if matches!(b & 127, 17 | 19) {
            return Ok(None);
        }
        self.can = if b == ZDLE { self.can + 1 } else { 0 };
        if self.can >= 5 {
            return Err(REMOTE_END);
        }
        match self.state {
            Seek | Pad | Type => {
                self.garbage += 1;
                if self.garbage > 8192 {
                    return Err(BAD);
                }
                self.state = match (&self.state, b) {
                    (_, b'*') => Pad,
                    (Pad, ZDLE) => Type,
                    (Type, b'B') => Hex,
                    (Type, b'A' | b'C') => {
                        self.wide = b == b'C';
                        Binary
                    }
                    _ => Seek,
                };
                return Ok(None);
            }
            Hex => {
                self.buffer.push(b);
                if self.buffer.len() < 14 {
                    return Ok(None);
                }
                let (kind, pos) = hex_header(&self.buffer)?;
                self.wide = false;
                self.buffer.clear();
                self.state = Seek;
                self.garbage = 0;
                return Ok(Some(Frame::Header(kind, pos)));
            }
            _ => {}
        }
        let c = if self.escaped {
            self.escaped = false;
            match b {
                END..=WAIT if matches!(self.state, Data) => {
                    self.state = Sum;
                    self.remaining = if self.wide { 4 } else { 2 };
                    self.buffer.push(b);
                    return Ok(None);
                }
                b'l' => 127,
                b'm' => 255,
                ZDLE => return Err(REMOTE_END),
                _ if b & 0x60 == 0x40 => b ^ 64,
                _ => return Err(BAD),
            }
        } else if b == ZDLE {
            self.escaped = true;
            return Ok(None);
        } else {
            b
        };
        self.buffer.push(c);
        match self.state {
            Binary if self.buffer.len() == if self.wide { 9 } else { 7 } => {
                let (kind, pos) = header(verify(&self.buffer, self.wide)?)?;
                self.buffer.clear();
                self.state = Seek;
                self.garbage = 0;
                Ok(Some(Frame::Header(kind, pos)))
            }
            Sum => {
                self.remaining -= 1;
                if self.remaining != 0 {
                    return Ok(None);
                }
                let n = verify(&self.buffer, self.wide)?.len();
                self.buffer.truncate(n);
                let end = self.buffer.pop().ok_or(BAD)?;
                self.state = Seek;
                Ok(Some(Frame::Packet(std::mem::take(&mut self.buffer), end)))
            }
            Data if self.buffer.len() > 65536 => Err(BAD),
            _ => Ok(None),
        }
    }
}
