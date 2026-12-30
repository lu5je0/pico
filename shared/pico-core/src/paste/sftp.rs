//! Upload-only SFTP v3. Bound the number of in-flight writes and account for
//! out-of-order acknowledgements. Commit only after every WRITE and CLOSE.
use super::{Sink, check};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
};

const WINDOW: usize = 24;
const STATUS: u8 = 101;

pub(super) struct Sftp<T> {
    stream: T,
    next: u32,
    handle: Vec<u8>,
    pending: BTreeMap<u32, usize>,
    confirmed: u64,
}

fn string(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
}

impl<T: Read + Write> Sftp<T> {
    pub fn new(stream: T) -> Self {
        Self {
            stream,
            next: 0,
            handle: vec![],
            pending: BTreeMap::new(),
            confirmed: 0,
        }
    }
    fn send(&mut self, op: u8, build: impl FnOnce(&mut Vec<u8>, &[u8])) -> io::Result<u32> {
        self.next = self.next.wrapping_add(1);
        let mut buf = Vec::with_capacity(if op == 6 { super::BLOCK + 288 } else { 300 });
        buf.extend_from_slice(&[0, 0, 0, 0, op]);
        buf.extend_from_slice(&self.next.to_be_bytes());
        build(&mut buf, &self.handle);
        let n = (buf.len() - 4) as u32;
        buf[..4].copy_from_slice(&n.to_be_bytes());
        self.stream.write_all(&buf)?;
        self.stream.flush()?;
        Ok(self.next)
    }
    fn packet(&mut self) -> io::Result<(u8, u32, Vec<u8>)> {
        let mut head = [0; 9];
        self.stream.read_exact(&mut head)?;
        let len = u32::from_be_bytes(head[..4].try_into().unwrap()) as usize;
        check((5..=262144).contains(&len), "SFTP 响应长度无效")?;
        let mut data = vec![0; len - 5];
        self.stream.read_exact(&mut data)?;
        Ok((
            head[4],
            u32::from_be_bytes(head[5..].try_into().unwrap()),
            data,
        ))
    }
    fn response(&mut self, id: u32, ty: u8) -> io::Result<Vec<u8>> {
        let (op, reply, data) = self.packet()?;
        check(reply == id && ty == op, "SFTP 拒绝请求或响应异常")?;
        if op == STATUS {
            check(data.starts_with(&[0; 4]), "SFTP 写入失败，请检查权限和空间")?;
        }
        Ok(data)
    }
    fn ack(&mut self) -> io::Result<()> {
        let (op, id, data) = self.packet()?;
        let n = self
            .pending
            .remove(&id)
            .ok_or_else(|| io::Error::other("SFTP 回复编号不匹配"))?;
        check(
            op == STATUS && data.starts_with(&[0; 4]),
            "SFTP 上传失败，请检查剩余空间",
        )?;
        self.confirmed += n as u64;
        Ok(())
    }
    fn remove(&mut self, op: u8, path: &str) -> io::Result<()> {
        let id = self.send(op, |b, _| string(b, path.as_bytes()))?;
        self.response(id, STATUS).map(drop)
    }
}

impl<T: Read + Write> Sink for Sftp<T> {
    fn begin(&mut self) -> io::Result<String> {
        self.stream.write_all(&[0, 0, 0, 5, 1, 0, 0, 0, 3])?;
        self.stream.flush()?;
        let (kind, version, _) = self.packet()?;
        check(kind == 2 && version == 3, "目标机未提供 SFTP v3")?;
        let dir = super::temporary()?;
        let id = self.send(14, |b, _| {
            string(b, dir.as_bytes());
            b.extend_from_slice(&4u32.to_be_bytes());
            b.extend_from_slice(&0o700u32.to_be_bytes());
        })?;
        self.response(id, STATUS)?;
        Ok(dir)
    }
    fn open(&mut self, path: &str) -> io::Result<()> {
        let id = self.send(3, |b, _| {
            string(b, path.as_bytes());
            for flag in [0x2au32, 4, 0o600] {
                b.extend_from_slice(&flag.to_be_bytes())
            }
        })?;
        let data = self.response(id, 102)?;
        check(
            (5..=260).contains(&data.len())
                && u32::from_be_bytes(data[..4].try_into().unwrap()) as usize == data.len() - 4,
            "SFTP 文件句柄无效",
        )?;
        self.handle = data;
        self.confirmed = 0;
        Ok(())
    }
    fn write_block(&mut self, offset: u64, data: &[u8]) -> io::Result<u64> {
        let id = self.send(6, |b, h| {
            b.extend_from_slice(h);
            b.extend_from_slice(&offset.to_be_bytes());
            string(b, data);
        })?;
        self.pending.insert(id, data.len());
        if self.pending.len() >= WINDOW {
            self.ack()?
        }
        Ok(self.confirmed)
    }
    fn close(&mut self) -> io::Result<()> {
        while !self.pending.is_empty() {
            self.ack()?
        }
        let id = self.send(4, |b, h| b.extend_from_slice(h))?;
        self.handle.clear();
        self.response(id, STATUS).map(drop)
    }
    fn rollback(&mut self, dir: &str, paths: &[String]) {
        // Don't wait for further acknowledgements if the stream has broken.
        for _ in 0..self.pending.len() {
            let old = self.pending.len();
            let _ = self.ack();
            if self.pending.len() == old {
                return;
            }
        }
        if !self.handle.is_empty() {
            let _ = self.close();
        }
        for p in paths {
            let _ = self.remove(13, p);
        }
        let _ = self.remove(15, dir);
    }
}
