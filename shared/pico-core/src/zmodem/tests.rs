use super::*;
#[test]
fn validates_handshakes() {
    assert_eq!(marker(b"**\x18B0100000023be50"), Some(b'R'));
    assert_eq!(marker(b"**\x18B00000000000000"), Some(b'S'));
    assert_eq!(marker(b"**\x18B0100000023be51"), None);
    for f in ["", "..", "../x", "a/b", "a\\b", "\u{202e}x", "x\ny"] {
        assert!(filename(f).is_err());
    }
}
#[test]
fn rejects_damaged_data() {
    let mut decoder = Decoder::default();
    decoder.data();
    let mut wire = vec![];
    packet(&mut wire, b"test".to_vec(), END);
    wire[0] ^= 1;
    assert!(
        wire.into_iter()
            .try_for_each(|b| decoder.byte(b).map(|_| ()))
            .is_err()
    );
}

#[derive(Default)]
struct Receiver {
    commits: usize,
    output: Vec<u8>,
    file: Vec<u8>,
}
impl Host for Receiver {
    fn send(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn pick(&mut self, _: bool, _: &str, _: u64) -> Result<()> {
        unreachable!()
    }
    fn read(&mut self, _: &mut [u8]) -> Result<usize> {
        unreachable!()
    }
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.file.extend(data);
        Ok(())
    }
    fn commit(&mut self, upload: bool) -> Result<()> {
        assert!(!upload);
        self.commits += 1;
        Ok(())
    }
    fn progress(&mut self, _: bool, _: &str, _: u64, _: u64) -> Result<()> {
        Ok(())
    }
    fn terminal(&mut self, data: &[u8]) -> Result<()> {
        self.output.extend(data);
        Ok(())
    }
}
fn download() -> (Protocol, Receiver) {
    let mut p = Protocol::new(b'S');
    p.state = Phase::Pick;
    p.size = 3;
    let mut host = Receiver::default();
    p.selected("x", 0, &mut host).unwrap();
    let mut data = Vec::new();
    binary(&mut data, ZDATA, 0);
    packet(&mut data, b"abc".to_vec(), END);
    assert!(!p.push(&data, &mut host).unwrap());
    (p, host)
}

#[test]
fn lost_or_fragmented_oo_preserves_prompt() {
    for (tail, expected) in [
        ("OO\x1b[32m$ ", "\x1b[32m$ "),
        ("\x1b[32m$ ", "\x1b[32m$ "),
        ("OK", "OK"),
        ("", ""),
    ] {
        let (mut p, mut host) = download();
        let frames = [
            hex(ZEOF, 3),
            hex(ZEOF, 3),
            hex(ZFIN, 0),
            tail.as_bytes().to_vec(),
        ]
        .concat();
        let mut finished = false;
        for byte in frames.chunks(1) {
            if finished {
                host.terminal(byte).unwrap()
            } else {
                finished = p.push(byte, &mut host).unwrap();
            }
        }
        if !finished {
            p.close_download(&mut host).unwrap();
        }
        assert_eq!(host.commits, 1);
        assert_eq!(host.file, b"abc");
        assert_eq!(host.output, expected.as_bytes());
    }
}

#[test]
fn completion_requires_correct_length_eof_and_valid_fin() {
    let (mut p, mut host) = download();
    assert!(p.close_download(&mut host).is_err());
    assert!(p.push(&hex(ZEOF, 2), &mut host).is_err());
    assert!(p.push(&hex(ZFIN, 0), &mut host).is_err());
    p.push(&hex(ZEOF, 3), &mut host).unwrap();
    assert!(p.close_download(&mut host).is_err());
    let mut damaged = hex(ZFIN, 0);
    damaged[8] ^= 1;
    assert!(p.push(&damaged, &mut host).is_err());
    assert!(p.close_download(&mut host).is_err());
    assert_eq!(host.commits, 0);
}
