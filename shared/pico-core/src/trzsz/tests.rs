use super::*;
use std::{
    collections::VecDeque,
    io::{Cursor, Read},
};

#[derive(Default)]
struct MemoryHost {
    outgoing: VecDeque<Vec<u8>>,
    source: Cursor<Vec<u8>>,
    received: Vec<u8>,
    pending: Option<(bool, String, u64)>,
    committed: bool,
    progress: u64,
}
impl Host for MemoryHost {
    fn send(&mut self, frame: &[u8]) -> Result<()> {
        self.outgoing.push_back(frame.to_vec());
        Ok(())
    }
    fn pick(&mut self, upload: bool, name: &str, total: u64) -> Result<()> {
        self.pending = Some((upload, name.to_owned(), total));
        Ok(())
    }
    fn read(&mut self, dst: &mut [u8]) -> Result<usize> {
        // Simulate a provider which can only fill part of the requested buffer.
        let n = dst.len().min(3);
        self.source.read(&mut dst[..n]).map_err(|_| IO)
    }
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.received.extend_from_slice(bytes);
        Ok(())
    }
    fn commit(&mut self, _: bool) -> Result<()> {
        assert!(!self.committed);
        self.committed = true;
        Ok(())
    }
    fn progress(&mut self, _: bool, _: &str, done: u64, total: u64) -> Result<()> {
        assert!(done >= self.progress && done <= total);
        self.progress = done;
        Ok(())
    }
    fn terminal(&mut self, _: &[u8]) -> Result<()> {
        panic!("unexpected terminal bytes")
    }
}

fn wire(protocol: &mut Protocol, host: &mut MemoryHost, line: &[u8]) -> Result<bool> {
    // Split the frame at every byte, including a possible Windows terminator.
    for b in line.strip_suffix(b"\n").unwrap() {
        assert!(!protocol.push(&[*b], false, host)?);
    }
    protocol.push(&[], true, host)
}

#[test]
fn interoperable_upload_and_download() -> Result<()> {
    for windows in [false, true] {
        for bytes in [b"".as_slice(), b"hello-123"] {
            let (mut sender, mut receiver) =
                (Protocol::new(b'R', windows), Protocol::new(b'S', windows));
            let (mut src, mut dst) = (MemoryHost::default(), MemoryHost::default());
            src.source = Cursor::new(bytes.to_vec());
            sender.start(&mut src)?;
            assert!(src.outgoing.is_empty() && src.pending.take().unwrap().0);
            sender.selected("测试 文件", bytes.len() as u64, &mut src)?;
            receiver.start(&mut dst)?;
            let cfg = format!("#CFG:{}\r\n", encode(br#"{"protocol":1,"bufsize":7}"#)?);
            for (p, h) in [(&mut receiver, &mut dst), (&mut sender, &mut src)] {
                let act = h.outgoing.pop_front().unwrap();
                assert!(act.starts_with(b"#ACT:"));
                assert_eq!(act.ends_with(b"!\n"), windows);
                assert!(!wire(p, h, cfg.as_bytes())?);
            }
            loop {
                let frame = src.outgoing.pop_front().unwrap();
                let done = wire(&mut receiver, &mut dst, &frame)?;
                if let Some(metadata) = dst.pending.take() {
                    assert_eq!(
                        metadata,
                        (false, "测试 文件".to_string(), bytes.len() as u64)
                    );
                    assert!(dst.outgoing.is_empty());
                    receiver.selected("", 0, &mut dst)?;
                }
                let ack = dst.outgoing.pop_front().unwrap();
                assert_eq!(done, wire(&mut sender, &mut src, &ack)?);
                assert_eq!(done, dst.committed);
                if done {
                    break;
                }
            }
            assert!(src.committed);
            assert_eq!(dst.received, bytes);
            assert_eq!(src.progress, bytes.len() as u64);
            assert_eq!(dst.progress, src.progress);
        }
    }
    Ok(())
}

#[test]
fn reject_unsafe_negotiation_and_oversize() -> Result<()> {
    for config in [
        r#"{"binary":true}"#,
        r#"{"directory":true}"#,
        r#"{"fork":true}"#,
        r#"{"overwrite":true}"#,
        r#"{"overwrite":"yes"}"#,
        r#"{"protocol":2}"#,
        r#"{"bufsize":-1}"#,
        r#"{"bufsize":0}"#,
        r#"{"client_files":[]}"#,
    ] {
        let mut host = MemoryHost::default();
        let mut p = Protocol::new(b'R', false);
        p.start(&mut host)?;
        p.selected("name.bin", 12, &mut host)?;
        let cfg = format!("#CFG:{}\n", encode(config.as_bytes())?);
        assert!(wire(&mut p, &mut host, cfg.as_bytes()).is_err());
        assert_eq!(host.outgoing.len(), 1);
        assert!(!host.committed);
    }
    let mut host = MemoryHost::default();
    let mut p = Protocol::new(b'S', false);
    p.start(&mut host)?;
    p.push(&vec![b'A'; HEADER], false, &mut host)?;
    assert!(p.push(b"x", true, &mut host).is_err());
    assert!(host.pending.is_none());
    Ok(())
}

#[test]
fn marker_port_and_id_are_metadata_only() {
    let recv = marker(b"::TRZSZ:TRANSFER:R:1.2.1:9838241876600:34097\r\r").unwrap();
    assert_eq!(recv.mode, b'R');
    assert!(!recv.windows);
    assert_eq!(recv.id.as_deref(), Some("9838241876600"));
    assert!(marker(b"::TRZSZ:TRANSFER:S:1.2.1:1").unwrap().windows);
    assert!(marker(b"::TRZSZ:TRANSFER:S:1.2.1:1:65536").is_none());
    assert!(marker(b"::TRZSZ:TRANSFER:S:1.2.1:1:22:junk").is_none());
}
