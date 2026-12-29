//! Group hints accompany the live list, never grant access or define a target.
//! Serialise writes per tab and replace each account's index atomically.
use super::{RemoteSession, linux, local, ssh};
use anyhow::{Result, ensure};
use pico_core::sessions::{Layout, annotate, valid_id};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn read(dir: &Path) -> Result<String> {
    let file = dir.join("layouts-v1");
    if !file.try_exists()? {
        return Ok(String::new());
    }
    let mut text = String::new();
    File::open(file)?.take(32769).read_to_string(&mut text)?;
    ensure!(text.len() <= 32768, "分屏记录过大");
    Ok(text)
}
pub(super) fn read_local(rows: &mut [RemoteSession]) -> Result<()> {
    let dir = local::runtime()?;
    local::private(&dir)?;
    Ok(annotate(rows, &read(&dir)?)?)
}

fn local_save(dir: &Path, body: &str) -> Result<()> {
    local::private(dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join("layouts.lock"))?;
    lock.lock()?;
    let old = read(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let mut seen = std::collections::HashSet::new();
    for line in body.lines().chain(old.lines()) {
        if let Some(id) = line.split_ascii_whitespace().next()
            && seen.insert(id)
        {
            writeln!(tmp, "{line}")?;
            if seen.len() == 128 {
                break;
            }
        }
    }
    tmp.persist(dir.join("layouts-v1"))?;
    Ok(())
}

// This control channel can only use the existing authenticated connection.
// The command is fixed. Session IDs and split paths travel solely on stdin.
const SAVE: &str = include_str!("../../../server/assets/relay/save-layout.sh");
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub socket: Option<PathBuf>,
    pub panes: Vec<(String, Layout)>,
}
impl Snapshot {
    fn save(&self) -> Result<()> {
        let mut body = String::new();
        for (id, l) in &self.panes {
            ensure!(valid_id(id) && l.valid(), "无效分屏记录");
            body.push_str(&format!(
                "{} {} {}{}\n",
                id,
                l.group,
                u8::from(l.focus),
                l.path
            ));
        }
        if let Some(socket) = &self.socket {
            let mut cmd = ssh::channel_command(socket, false);
            cmd.arg(format!("exec sh -c '{}'", SAVE.replace('\'', "'\\''")));
            linux::execute(
                None,
                cmd,
                body.as_bytes(),
                Instant::now() + Duration::from_secs(6),
            )?;
        } else {
            local_save(&local::runtime()?, &body)?;
        }
        Ok(())
    }
}
#[derive(Default, Clone)]
pub struct Writer(Arc<Mutex<Queue>>);
#[derive(Default)]
struct Queue {
    running: bool,
    next: Option<Snapshot>,
}
impl Writer {
    pub fn submit(&self, snapshot: Snapshot) -> bool {
        let mut q = self.0.lock().unwrap();
        q.next = Some(snapshot);
        !std::mem::replace(&mut q.running, true)
    }
    pub fn run(&self) -> Result<()> {
        loop {
            let next = {
                let mut q = self.0.lock().unwrap();
                let Some(s) = q.next.take() else {
                    q.running = false;
                    return Ok(());
                };
                s
            };
            if let Err(e) = next.save() {
                let mut q = self.0.lock().unwrap();
                if q.next.is_none() {
                    q.running = false;
                    return Err(e);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_and_local_files_match() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(
            dir.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        for update in [
            "a g 0L500\nb g 1R500\n",
            "c j 0U250\nd j 1D250\n",
            "a g 1L444\nb g 0R444\n",
        ] {
            local_save(dir.path(), update).unwrap();
            #[cfg(target_os = "linux")]
            {
                let mut cmd = std::process::Command::new("sh");
                cmd.arg("-c").arg(SAVE).env("XDG_STATE_HOME", dir.path());
                linux::execute(
                    None,
                    cmd,
                    update.as_bytes(),
                    Instant::now() + Duration::from_secs(4),
                )
                .unwrap();
                assert_eq!(
                    read(dir.path()).unwrap(),
                    read(&dir.path().join("pico")).unwrap()
                );
            }
        }
        assert_eq!(read(dir.path()).unwrap().lines().count(), 4);
    }
}
