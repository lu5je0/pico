use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::ZlibEncoder};
use md5::{Digest, Md5};
use std::{fs, io::Write};

const SEND: &[u8] = b"::TRZSZ:TRANSFER:S:1.2.1:1234567890100:0\r\r\n";
const RECEIVE: &[u8] = b"::TRZSZ:TRANSFER:R:1.2.1:1234567890100:0\r\r\n";
fn encoded(data: &[u8]) -> String {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(data).unwrap();
    STANDARD.encode(z.finish().unwrap())
}
fn start_download(filter: &mut Filter, out: &mut VecDeque<u8>, name: &str) -> Option<u64> {
    filter.event(Event::Data(SEND.to_vec()), out);
    let header = format!(
        "#CFG:{}\n#NUM:1\n#NAME:{}\n#SIZE:3\n",
        encoded(b"{}"),
        encoded(name.as_bytes())
    );
    for part in header.as_bytes().chunks(7) {
        filter.event(Event::Data(part.to_vec()), out);
    }
    filter.drain().find_map(|e| match e {
        Event::Transfer(Transfer::Pick {
            id,
            upload: false,
            size: 3,
            ..
        }) => Some(id),
        _ => None,
    })
}

#[test]
fn fragmented_marker_requires_a_current_dialog_answer() {
    for at in 0..=RECEIVE.len() {
        let mut f = Filter::new(Scope::Remote);
        let mut out = VecDeque::new();
        f.event(Event::Data(RECEIVE[..at].to_vec()), &mut out);
        f.event(Event::Data(RECEIVE[at..].to_vec()), &mut out);
        assert!(out.is_empty());
        let id = f.active.as_ref().unwrap().id;
        f.choose(id + 1, None, &mut out);
        assert!(out.is_empty());
        f.choose(id, None, &mut out);
        assert!(out.make_contiguous().starts_with(b"#ACT:"));
        assert!(f.active.is_none());
        f.event(Event::Data(RECEIVE.to_vec()), &mut out);
        assert!(f.active.is_none());
    }
}

#[test]
fn local_rz_accepts_the_optional_port_and_waits_for_file_selection() {
    let trigger = b"::TRZSZ:TRANSFER:R:1.2.1:9838241876600:34097\r\r\n";
    let mut f = Filter::new(Scope::Local);
    let mut out = VecDeque::new();
    for byte in trigger {
        f.event(Event::Data(vec![*byte]), &mut out);
    }
    assert!(
        f.drain()
            .any(|e| matches!(e, Event::Transfer(Transfer::Pick { upload: true, .. })))
    );
    assert!(out.is_empty());
}
#[test]
fn authentication_channels_and_passive_viewers_never_reply() {
    let mut out = VecDeque::new();
    for scope in [Scope::Raw, Scope::Shared, Scope::Viewport] {
        let mut f = Filter::new(scope);
        f.event(Event::Data(SEND.to_vec()), &mut out);
        assert!(out.is_empty());
        assert!(f.drain().all(|e| !matches!(e, Event::Transfer(_))));
    }
    let mut f = Filter::new(Scope::Viewport);
    f.event(
        Event::Viewport {
            cols: 80,
            rows: 24,
            owner: true,
        },
        &mut out,
    );
    f.event(Event::Data(SEND.to_vec()), &mut out);
    assert!(!out.is_empty());
    f.event(
        Event::Viewport {
            cols: 80,
            rows: 24,
            owner: false,
        },
        &mut out,
    );
    assert!(f.active.is_none() && out.is_empty());
}

#[test]
fn binary_graphics_and_password_prompts_are_unchanged() {
    let mut f = Filter::new(Scope::Remote);
    let mut out = VecDeque::new();
    for bytes in [
        b"Password:".to_vec(),
        b"::".to_vec(),
        b"echo\x1b[6n".to_vec(),
        b"\x1b_Gm=1;".repeat(8192),
    ] {
        let copy = bytes.clone();
        f.event(Event::Data(bytes), &mut out);
        let stream: Vec<u8> = f
            .drain()
            .flat_map(|e| match e {
                Event::Data(b) => b,
                _ => panic!("unexpected transfer"),
            })
            .collect();
        assert_eq!(stream, copy);
    }
    assert!(out.is_empty());
}

#[test]
fn malicious_filenames_never_prompt() {
    for name in [
        ".",
        "..",
        "/a",
        "..\\a",
        "a:b",
        "a/b",
        "a\nb",
        "\u{202e}bad",
        "\u{200b}.txt",
    ] {
        let mut f = Filter::new(Scope::Remote);
        assert!(
            start_download(&mut f, &mut VecDeque::new(), name).is_none(),
            "{name:?}"
        );
        assert!(f.active.is_none());
    }
}

#[test]
fn temporary_file_only_published_after_checksum_and_never_overwrites() {
    for case in [
        "ok",
        "wrong digest",
        "damaged frame",
        "collision",
        "cancel",
        "disconnect",
        "oversized",
    ] {
        let mut f = Filter::new(Scope::Remote);
        let mut out = VecDeque::new();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("目标.bin");
        let id = start_download(&mut f, &mut out, "源.bin").unwrap();
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
        f.choose(id, Some(path.clone()), &mut out);
        assert!(!path.exists());
        if case == "collision" {
            fs::write(&path, b"existing").unwrap();
        }
        let mut data = encoded(if case == "oversized" { b"abcd" } else { b"abc" });
        if case == "damaged frame" {
            data.truncate(data.len() - 4);
        }
        f.event(
            Event::Data(format!("#DATA:{data}\n").into_bytes()),
            &mut out,
        );
        match case {
            "cancel" => f.cancel(id, &mut out),
            "disconnect" => f.eof(&mut out),
            "damaged frame" | "oversized" => {}
            _ => {
                let hash = Md5::digest(if case == "wrong digest" {
                    b"def"
                } else {
                    b"abc"
                });
                f.event(
                    Event::Data(format!("#MD5:{}\n", encoded(&hash)).into_bytes()),
                    &mut out,
                );
            }
        }
        assert!(f.active.is_none(), "{case}");
        assert!(f.drain().any(
            |e| matches!(e,Event::Transfer(Transfer::Finished{success,..}) if success==(case=="ok"))
        ));
        let count = fs::read_dir(tmp.path()).unwrap().count();
        match case {
            "ok" => {
                assert_eq!(count, 1);
                assert_eq!(fs::read(path).unwrap(), b"abc");
            }
            "collision" => {
                assert_eq!(count, 1);
                assert_eq!(fs::read(path).unwrap(), b"existing");
            }
            _ => assert_eq!(count, 0, "{case}"),
        }
        f.event(Event::Data(b"prompt> ".to_vec()), &mut out);
        assert!(
            f.drain()
                .any(|e| matches!(e,Event::Data(b) if b==b"prompt> "))
        );
    }
}
