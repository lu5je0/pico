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
