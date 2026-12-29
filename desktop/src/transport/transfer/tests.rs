use super::*;
const RZ: &[u8] = b"**\x18B0100000023be50\r\x8a\x11";
#[test]
fn every_split() {
    for i in 0..=RZ.len() {
        let mut f = Filter::new(Scope::Remote);
        let mut out = VecDeque::new();
        for part in [&RZ[..i], &RZ[i..]] {
            f.event(Event::Data(part.to_vec()), &mut out);
        }
        let mut events = f
            .drain()
            .filter(|e| !matches!(e, Event::Data(d) if d == b"*" || d == b"**"));
        assert!(matches!(
            events.next(),
            Some(Event::Transfer(Transfer::Pick { upload: true, .. }))
        ));
        assert!(events.next().is_none());
    }
}
#[test]
fn passive() {
    for scope in [Scope::Raw, Scope::Viewport, Scope::Shared] {
        let mut f = Filter::new(scope);
        let mut out = VecDeque::new();
        f.event(Event::Data(RZ.to_vec()), &mut out);
        assert!(out.is_empty());
        assert!(!f.drain().any(|e| matches!(e, Event::Transfer(_))));
    }
}
#[test]
fn ordinary_output() {
    let mut f = Filter::new(Scope::Remote);
    let mut out = VecDeque::new();
    let input = b"**bold*abc**\x18B0100000023be51\rtest";
    for c in input {
        f.event(Event::Data(vec![*c]), &mut out);
    }
    f.eof(&mut out);
    let mut v = Vec::new();
    for ev in f.drain() {
        if let Event::Data(d) = ev {
            v.extend(d)
        } else {
            panic!()
        }
    }
    assert_eq!(v, input);
    assert!(out.is_empty());
}

#[test]
fn typed_stars_are_immediate() {
    let mut f = Filter::new(Scope::Remote);
    let mut out = VecDeque::new();
    for _ in 0..4 {
        f.event(Event::Data(vec![b'*']), &mut out);
        assert!(matches!(f.drain().next(),Some(Event::Data(d)) if d == b"*"));
    }
    f.eof(&mut out);
    assert!(f.drain().next().is_none());
}
