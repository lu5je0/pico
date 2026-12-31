//! Opt-in test for the *actual local shell entry point*. A valid marker parser
//! alone cannot catch accidentally bypassing the filter on local PTYs.
use crate::transport::{Event, Pty, Target, Transfer};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

#[test]
#[ignore = "Requires zsh and lrzsz in PATH"]
fn rz_sz_local_pty() {
    const CHILD: &str = "PICO_TEST_ZMODEM_ROOT";
    let Some(dir) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let zsh = Command::new("sh")
            .args([
                "-c",
                "command -v zsh && command -v rz >/dev/null && command -v sz >/dev/null",
            ])
            .output()
            .unwrap();
        assert!(
            zsh.status.success(),
            "install zsh and lrzsz before running this test"
        );
        let path = root.path();
        fs::write(path.join(".zshrc"), "PS1='ready> '\n").unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--nocapture", "rz_sz_local_pty"])
            .env(CHILD, path)
            .env("HOME", path)
            .env("ZDOTDIR", path)
            .env("SHELL", String::from_utf8(zsh.stdout).unwrap().trim())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    };
    let root = PathBuf::from(dir);
    let peer = root.join("target");
    fs::create_dir(&peer).unwrap();
    let input = root.join("中文.txt");
    let output = root.join("本地副本 #1.txt");
    let contents = (0..100_001usize)
        .map(|i| (i % 251) as u8)
        .collect::<Vec<_>>();
    fs::write(&input, &contents).unwrap();
    let (tx, rx) = async_channel::bounded(32);
    let pty = Pty::spawn(
        &Target::Local {
            cwd: Some(peer.clone()),
            launch: None,
            relay: crate::transport::Relay::Off,
        },
        100,
        32,
        1000,
        704,
        tx,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut ready = String::new();
    let mut finished = 0;
    loop {
        assert!(
            Instant::now() < deadline,
            "transfer stalled at phase {finished}"
        );
        let Ok(event) = rx.try_recv() else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        match event {
            Event::Data(bytes) => {
                ready.push_str(&String::from_utf8_lossy(&bytes));
                if ready.contains("ready> ") {
                    ready.clear();
                    match finished {
                        0 => pty.write(b"rz\r"),
                        1 => pty.write("sz 中文.txt\r".as_bytes()),
                        _ => break,
                    }
                }
            }
            Event::Transfer(Transfer::Pick { id, upload, .. }) => {
                assert_eq!(upload, finished == 0);
                pty.choose_file(
                    id,
                    Ok(Some(if upload {
                        input.clone()
                    } else {
                        output.clone()
                    })),
                );
            }
            Event::Transfer(Transfer::Finished {
                success,
                detail,
                saved,
                ..
            }) => {
                assert!(success, "{detail}");
                assert_eq!(saved.as_ref(), (finished == 1).then_some(&output));
                finished += 1;
            }
            Event::Exit(reason) => panic!("{reason}"),
            _ => {}
        }
    }
    assert_eq!(finished, 2);
    assert!(fs::read(peer.join("中文.txt")).unwrap() == contents);
    assert!(fs::read(output).unwrap() == contents);
}
