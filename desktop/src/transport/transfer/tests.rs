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
fn markdown_and_stray_can_bytes_do_not_hide_a_split_marker() {
    let prefix = b"**bold**\x18X * bullet *\x18 **\x18B0100000023be51\n***";
    let input = [prefix.as_slice(), RZ].concat();
    for cut in 0..=input.len() {
        let mut f = Filter::new(Scope::Local);
        let mut out = VecDeque::new();
        let mut text = Vec::new();
        let mut picks = 0;
        for part in [&input[..cut], &input[cut..]] {
            f.event(Event::Data(part.to_vec()), &mut out);
            for event in f.drain() {
                match event {
                    Event::Data(data) => text.extend(data),
                    Event::Transfer(Transfer::Pick { upload: true, .. }) => picks += 1,
                    _ => panic!("unexpected event at {cut}"),
                }
            }
        }
        assert_eq!(picks, 1, "split {cut}");
        // The one or two stars already echoed at the split stay visible.
        let header = cut.saturating_sub(prefix.len());
        let echoed = if header < MAX_MARK { header.min(2) } else { 0 };
        assert_eq!(text, &input[..prefix.len() + echoed], "split {cut}");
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

#[test]
fn picker_errors_and_cancellation_keep_distinct_details() {
    for (choice, expected) in [
        (Ok(None), "已取消传输"),
        (
            Err(anyhow::anyhow!("portal unavailable")),
            "文件选择器出错 · portal unavailable",
        ),
        (Ok(Some(PathBuf::from("relative"))), "请选择绝对路径"),
    ] {
        let mut f = Filter::new(Scope::Remote);
        let mut out = VecDeque::new();
        f.event(Event::Data(RZ.to_vec()), &mut out);
        let id = f.active.as_ref().unwrap().id;
        f.drain().for_each(drop);
        f.choose(id.wrapping_add(1), Ok(None), &mut out);
        assert!(f.active.is_some());
        f.choose(id, choice, &mut out);
        assert!(
            f.drain()
                .any(|event| matches!(event, Event::Transfer(Transfer::Finished {
            success: false, detail, saved: None, ..
        }) if detail == expected))
        );
    }
}
