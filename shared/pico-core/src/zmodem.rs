//! Single-file ZMODEM for lrzsz over an 8-bit clean PTY.
//! Only a host picker may grant file access. Never execute ZCOMMAND.
#[cfg(feature = "ffi")]
mod ffi;
#[cfg(test)]
mod tests;
mod wire;
use wire::*;

pub const BAD: &str = "ZMODEM 帧无效";
pub const IO: &str = "文件读写失败";
pub const REMOTE_END: &str = "远端已取消传输";
pub type Result<T> = std::result::Result<T, &'static str>;
pub use wire::{MARK, MAX_MARK, marker};
pub fn filename(name: &str) -> Result<&str> {
    if name.trim().is_empty()
        || matches!(name, "." | "..")
        || name.len() > 255
        || name.chars().any(|c| {
            c.is_control()
                || matches!(c,
          '/'|'\\'|':'|'\u{ad}'|'\u{600}'..='\u{605}'|'\u{61c}'|'\u{6dd}'|'\u{70f}'|
          '\u{890}'..='\u{891}'|'\u{8e2}'|'\u{180e}'|'\u{200b}'..='\u{200f}'|
          '\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'|'\u{fff9}'..='\u{fffb}'|
          '\u{110bd}'|'\u{110cd}'|'\u{13430}'..='\u{1343f}'|'\u{1bca0}'..='\u{1bca3}'|
          '\u{1d173}'..='\u{1d17a}'|'\u{e0001}'|'\u{e0020}'..='\u{e007f}')
        })
    {
        return Err("文件名无效或包含路径");
    }
    Ok(name)
}
pub trait Host {
    fn send(&mut self, frame: &[u8]) -> Result<()>;
    fn pick(&mut self, upload: bool, name: &str, total: u64) -> Result<()>;
    fn read(&mut self, dst: &mut [u8]) -> Result<usize>;
    fn write(&mut self, data: &[u8]) -> Result<()>;
    fn commit(&mut self, upload: bool) -> Result<()>;
    fn progress(&mut self, upload: bool, name: &str, done: u64, total: u64) -> Result<()>;
    fn terminal(&mut self, bytes: &[u8]) -> Result<()>;
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Phase {
    Pick,
    Offer,
    Sending,
    Sent,
    File,
    Metadata,
    Receiving,
    ClosedFile,
    Finish,
    FinishLine,
    OverAndOut,
}

pub struct Protocol {
    upload: bool,
    state: Phase,
    decoder: Decoder,
    name: String,
    size: u64,
    offset: u64,
    oo: usize,
    download_selected: bool,
}
impl Protocol {
    pub fn new(mode: u8) -> Self {
        let upload = mode == b'R';
        Self {
            upload,
            state: if upload { Phase::Pick } else { Phase::File },
            decoder: Decoder::default(),
            name: String::new(),
            size: 0,
            offset: 0,
            oo: 0,
            download_selected: false,
        }
    }
    pub fn upload(&self) -> bool {
        self.upload
    }
    pub fn picking(&self) -> bool {
        self.state == Phase::Pick
    }
    pub fn success_message(&self) -> String {
        format!(
            "{} {}",
            if self.upload {
                "已上传"
            } else {
                "已接收"
            },
            self.name
        )
    }
    pub fn start(&mut self, h: &mut impl Host) -> Result<()> {
        if self.upload {
            h.pick(true, "", 0)
        } else {
            h.send(&hex(ZRINIT, FLAGS))
        }
    }
    pub fn selected(&mut self, name: &str, size: u64, h: &mut impl Host) -> Result<()> {
        if !self.picking() {
            return Err(BAD);
        }
        if self.upload {
            if size > u32::MAX as u64 {
                return Err("文件超过 ZMODEM 4 GiB 限制");
            }
            self.name = filename(name)?.to_owned();
            self.size = size;
            self.state = Phase::Offer;
            let mut frame = Vec::new();
            binary(&mut frame, ZFILE, 0);
            packet(
                &mut frame,
                format!("{name}\0{size} 0 100644 0 1 {size}\0").into_bytes(),
                WAIT,
            );
            h.send(&frame)?;
        } else {
            self.download_selected = true;
            self.state = Phase::Receiving;
            h.send(&hex(ZRPOS, 0))?;
        }
        h.progress(self.upload, &self.name, 0, self.size)
    }
    pub fn finish(&mut self, success: bool, h: &mut impl Host) -> Result<()> {
        if !success {
            h.send(&[24; 10])?;
        }
        Ok(())
    }
    // Bound each burst so a slow SSH channel cannot enqueue the entire upload.
    fn burst(&mut self, h: &mut impl Host) -> Result<()> {
        let mut out = Vec::with_capacity(40000);
        binary(&mut out, ZDATA, self.offset as u32);
        for i in 0..32 {
            let n = (self.size - self.offset).min(1024) as usize;
            let mut data = vec![0; n];
            let mut p = 0;
            while p < n {
                let k = h.read(&mut data[p..])?;
                if k == 0 || k > n - p {
                    return Err(IO);
                }
                p += k;
            }
            self.offset += n as u64;
            let end = if self.offset == self.size {
                END
            } else if i == 31 {
                WAIT
            } else {
                MORE
            };
            packet(&mut out, data, end);
            if end == END {
                binary(&mut out, ZEOF, self.offset as u32);
                self.state = Phase::Sent;
                break;
            }
            self.state = Phase::Sending;
        }
        h.send(&out)
    }
    fn packet(&mut self, data: &[u8], end: u8, h: &mut impl Host) -> Result<()> {
        if self.state == Phase::Metadata {
            let mut fields = data.split(|b| *b == 0);
            let name = filename(std::str::from_utf8(fields.next().ok_or(BAD)?).map_err(|_| BAD)?)?;
            let len = fields
                .next()
                .ok_or(BAD)?
                .split(|c| *c == 32)
                .next()
                .ok_or(BAD)?;
            let size = std::str::from_utf8(len)
                .map_err(|_| BAD)?
                .parse::<u32>()
                .map_err(|_| "文件长度无效或超过 4 GiB")? as u64;
            // sz can repeat the offer while the platform picker is open.
            // Never open another picker or change the selected file on retry.
            if !self.name.is_empty() {
                if self.name != name || self.size != size {
                    return Err(BAD);
                }
                self.state = if self.download_selected {
                    Phase::Receiving
                } else {
                    Phase::Pick
                };
                return Ok(());
            }
            self.name = name.to_owned();
            self.size = size;
            self.state = Phase::Pick;
            return h.pick(false, &self.name, self.size);
        }
        if self.state != Phase::Receiving || self.offset + data.len() as u64 > self.size {
            return Err(BAD);
        }
        if !data.is_empty() {
            h.write(data)?;
        }
        self.offset += data.len() as u64;
        h.progress(false, &self.name, self.offset, self.size)?;
        if matches!(end, QUERY | WAIT) {
            h.send(&hex(ZACK, self.offset as u32))?;
        }
        if matches!(end, QUERY | MORE) {
            self.decoder.data();
        }
        Ok(())
    }
    /// After matching ZEOF and a verified ZFIN, the sender may restore the
    /// PTY before its final "OO" gets through. No file data is pending here.
    pub fn awaiting_close(&self) -> bool {
        self.state == Phase::OverAndOut
    }

    pub fn close_download(&mut self, h: &mut impl Host) -> Result<()> {
        if !self.awaiting_close() {
            return Err(BAD);
        }
        h.commit(false)?;
        // A single O followed by ordinary text belongs to the shell.
        if self.oo == 1 {
            h.terminal(b"O")?;
        }
        Ok(())
    }

    pub fn push(&mut self, part: &[u8], h: &mut impl Host) -> Result<bool> {
        use Phase::*;
        for (i, &c) in part.iter().enumerate() {
            // lrzsz ends its hex ZFIN with CR and LF (or LF with parity).
            // The last two bytes may arrive in separate SSH reads.
            if self.state == FinishLine {
                match c {
                    13 => continue,
                    10 | 138 => {}
                    _ => return Err(BAD),
                }
                h.send(b"OO")?;
                h.commit(true)?;
                if i + 1 < part.len() {
                    h.terminal(&part[i + 1..])?;
                }
                return Ok(true);
            }
            if self.state == OverAndOut {
                let tail = match c {
                    13 | 10 | 138 | 17 if self.oo == 0 => continue,
                    b'O' => {
                        self.oo += 1;
                        if self.oo == 1 {
                            continue;
                        }
                        &part[i + 1..]
                    }
                    // The shell may already have printed its prompt. Preserve
                    // that first byte too, especially ESC for a colored prompt.
                    _ => &part[i..],
                };
                self.close_download(h)?;
                if !tail.is_empty() {
                    h.terminal(tail)?;
                }
                return Ok(true);
            }
            let Some(frame) = self.decoder.byte(c)? else {
                continue;
            };
            let (kind, pos) = match frame {
                Frame::Packet(data, end) => {
                    self.packet(&data, end, h)?;
                    continue;
                }
                Frame::Header(kind, pos) => (kind, pos),
            };
            match (self.state, kind) {
                (File, ZRQINIT) => h.send(&hex(ZRINIT, FLAGS))?,
                (File | Pick | Receiving, ZFILE) if !self.upload && self.offset == 0 => {
                    self.state = Metadata;
                    self.decoder.data();
                }
                (Receiving, ZDATA) if pos as u64 == self.offset => self.decoder.data(),
                (Receiving | ClosedFile, ZEOF)
                    if pos as u64 == self.size && self.offset == self.size =>
                {
                    self.state = ClosedFile;
                    h.send(&hex(ZRINIT, FLAGS))?;
                }
                (ClosedFile, ZFIN) => {
                    self.state = OverAndOut;
                    h.send(&hex(ZFIN, 0))?;
                }
                (ClosedFile, ZFILE) => return Err("请一次发送一个文件"),
                (Offer | Pick, ZRINIT) if self.upload => {}
                (Offer, ZRPOS) if pos == 0 => self.burst(h)?,
                (Sending, ZACK) if pos as u64 == self.offset => {
                    h.progress(true, &self.name, self.offset, self.size)?;
                    self.burst(h)?;
                }
                (Sent, ZRINIT) => {
                    h.progress(true, &self.name, self.size, self.size)?;
                    self.state = Finish;
                    h.send(&hex(ZFIN, 0))?;
                }
                (Finish, ZFIN) => self.state = FinishLine,
                (_, ZSKIP) => return Err("接收方跳过该文件，可能已存在"),
                (_, 7 | 16) => return Err(REMOTE_END),
                (_, 18) => return Err("禁止 ZMODEM 远程命令"),
                _ => return Err(BAD),
            }
        }
        Ok(false)
    }
}
