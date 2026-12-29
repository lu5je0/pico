//! Local terminal-browser file frames. A PTY is untrusted even in a local
//! shell (it can run ssh). Merely printing a path must never grant access.
//! Anything unknown stays byte-for-byte intact for the file-disabled VT.
use super::Event;
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    env,
    fs::{File, Metadata},
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
};

const PROBE: &[u8] = b"\x1b_Gi=300,a=q,t=f,f=32,s=1,v=1;";
const DIRECT_PROBE: &[u8] = b"\x1b_Gi=300,a=q,t=d,f=32,s=1,v=1;AAAAAA==\x1b\\";
const FRAME: &[u8] = b"\x1b_Ga=T,f=32,s=";
const MAX_APC: usize = 512;
const SLOTS: usize = 8;

#[derive(Debug)]
pub struct BrowserFrame {
    file: File, // The descriptor pins one verified inode until the renderer consumes it.
    width: u32,
    height: u32,
}

impl BrowserFrame {
    pub(crate) fn parts(&self) -> (RawFd, u32, u32) {
        (self.file.as_raw_fd(), self.width, self.height)
    }
}

#[derive(Default)]
pub(super) struct Browser {
    pending: Vec<u8>,
    grant: Option<Grant>,
}

#[cfg(target_os = "linux")]
#[path = "browser/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "browser/macos.rs"]
mod platform;
use platform::{Owner, mapped, pin};

struct Grant {
    owner: Owner,
    session: u32,
    slots: [Option<File>; SLOTS],
}

fn decimal(s: &str) -> Option<u32> {
    let n: u32 = s.parse().ok()?;
    (n > 0 && s.as_bytes()[0] != b'0' && s.as_bytes()[0].is_ascii_digit()).then_some(n)
}

fn counter(s: &str) -> Option<u32> {
    if s == "0" { Some(0) } else { decimal(s) }
}

// Only accept the media, IDs and flags reproduced by the pinned-fd writer.
// A probe never causes any file content to be read.
struct Request {
    daemon: i32,
    session: u32,
    slot: usize,
    size: Option<(u32, u32)>,
    path: PathBuf,
}

fn parse(apc: &[u8], tmp: &Path) -> Option<Request> {
    let body = apc.strip_suffix(b"\x1b\\")?;
    let (size, encoded) = if let Some(encoded) = body.strip_prefix(PROBE) {
        (None, encoded)
    } else {
        let body = std::str::from_utf8(body.strip_prefix(FRAME)?).ok()?;
        let (width, rest) = body.split_once(",v=")?;
        let (height, rest) = rest.split_once(",t=f,i=1,p=1,C=1,")?;
        let (flags, encoded) = rest.split_once(';')?;
        // 0.13.4 spells out Kitty's default layer. The pinned-fd command
        // omits z, so accepting any other value would change the placement.
        if !matches!(flags, "q=2" | "z=0,q=2") {
            return None;
        }
        let (w, h) = (decimal(width)?, decimal(height)?);
        if !crate::terminal::valid_image(w, h) {
            return None;
        }
        (Some((w, h)), encoded.as_bytes())
    };
    let path = String::from_utf8(STANDARD.decode(encoded).ok()?).ok()?;
    let name = Path::new(&path).file_name()?.to_str()?;
    // One daemon can serve many terminals. Each has its own ring, and
    // resizing that terminal advances only the generation within its ring.
    let (pid, ring) = name
        .strip_prefix("terminal-browser-")?
        .strip_suffix(".rgba")?
        .split_once('-')?;
    let (session, ring) = ring.split_once('-')?;
    let session = counter(session)?;
    let (generation, slot) = ring.split_once('-')?;
    if counter(generation)? != 0 && size.is_none() {
        return None;
    }
    let daemon = i32::try_from(decimal(pid)?).ok()?;
    let [digit @ b'0'..=b'8'] = slot.as_bytes() else {
        return None;
    };
    let slot = usize::from(digit - b'0');
    if daemon <= 1
        || (slot == SLOTS) != size.is_none()
        || !tmp.is_absolute()
        || tmp.join(name).as_os_str() != path.as_str()
    {
        return None;
    }
    Some(Request {
        daemon,
        session,
        slot,
        size,
        path: path.into(),
    })
}

impl Grant {
    fn authorize(master: &File, req: &Request) -> Option<Self> {
        let owner = Owner::authorize(master, req.daemon)?;
        if req.size.is_none() {
            // Check the probe without ever reading its contents. A frame
            // arriving without a probe goes through frame() before caching.
            let (probe, meta) = pin(&req.path)?;
            if meta.len() != 4
                || !matches!(meta.mode() & 0o7777, 0o600 | 0o644)
                || !owner.can_inspect(&probe)
                || !owner.live(master)
            {
                return None;
            }
        }
        Some(Self {
            owner,
            session: req.session,
            slots: Default::default(),
        })
    }

    fn frame(&mut self, master: &File, req: &Request) -> Option<BrowserFrame> {
        let (width, height) = req.size?;
        if req.daemon != self.owner.daemon
            || req.session != self.session
            || !self.owner.live(master)
        {
            return None;
        }
        let (file, meta) = pin(&req.path)?;
        if meta.mode() & 0o7777 != 0o600 || meta.len() != u64::from(width) * u64::from(height) * 4 {
            return None;
        }
        // Keep each verified inode pinned, preventing inode number reuse.
        // Only rescan the daemon's mappings on first use or replacement.
        let old = &mut self.slots[req.slot];
        if !old
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .is_some_and(|m| m.dev() == meta.dev() && m.ino() == meta.ino())
        {
            if !mapped(self.owner.daemon, &req.path, &file, &meta) || !self.owner.live(master) {
                return None;
            }
            self.slots[req.slot] = Some(file.try_clone().ok()?);
        }
        Some(BrowserFrame {
            file,
            width,
            height,
        })
    }
}

impl Browser {
    pub(super) fn pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn flush(&mut self, emit: impl FnOnce(Event) -> Result<()>) -> Result<()> {
        if self.pending() {
            emit(Event::Data(std::mem::take(&mut self.pending)))?;
        }
        Ok(())
    }

    fn accept(&mut self, master: &File, apc: &[u8]) -> Option<Event> {
        let request = parse(apc, &env::temp_dir())?;
        #[cfg(target_os = "macos")]
        let request = {
            // Darwin's TMPDIR commonly starts with /var, a symlink to /private/var.
            // Resolve the trusted directory alone, never the frame name.
            let mut req = request;
            req.path = env::temp_dir()
                .canonicalize()
                .ok()?
                .join(req.path.file_name()?);
            req
        };
        if request.size.is_none() {
            self.grant = Grant::authorize(master, &request);
            self.grant.as_ref()?;
            return Some(Event::Data(DIRECT_PROBE.to_vec()));
        }
        if let Some(grant) = &mut self.grant
            && grant.owner.daemon == request.daemon
        {
            return grant.frame(master, &request).map(Event::Browser);
        }
        // The Kitty query is optional (e.g. TERMINAL_BROWSER_FRAMES=file
        // or a client reattaching to an already running local browser).
        // A fresh owner must prove both PTY identities and a writable
        // mapping of this exact frame before we retain any descriptors.
        let mut grant = Grant::authorize(master, &request)?;
        let frame = grant.frame(master, &request)?;
        self.grant = Some(grant);
        Some(Event::Browser(frame))
    }

    pub(super) fn feed(
        &mut self,
        master: &File,
        bytes: &[u8],
        mut emit: impl FnMut(Event) -> Result<()>,
    ) -> Result<()> {
        // Release cached file references when the CLI exits or loses the
        // foreground job (including shell commands that start an SSH client).
        if self.grant.as_ref().is_some_and(|g| !g.owner.live(master)) {
            self.grant = None;
        }
        let mut joined;
        let bytes = if self.pending() {
            joined = std::mem::take(&mut self.pending);
            joined.extend_from_slice(bytes);
            &joined[..]
        } else {
            bytes
        };
        let mut start = 0;
        let mut scan = 0;
        while let Some(pos) = bytes[scan..].iter().position(|b| *b == 0x1b) {
            let at = scan + pos;
            scan = at + 1;
            let tail = &bytes[at..];
            if ![PROBE, FRAME]
                .iter()
                .any(|p| p.starts_with(tail) || tail.starts_with(p))
            {
                continue;
            }
            let limit = tail.len().min(MAX_APC);
            let end = tail[1..limit]
                .iter()
                .position(|b| *b == 0x1b)
                .map(|i| i + 1);
            if let Some(stop) = end
                && tail.get(stop + 1) == Some(&b'\\')
            {
                scan = at + stop + 2;
                if let Some(event) = self.accept(master, &bytes[at..scan]) {
                    if at > start {
                        emit(Event::Data(bytes[start..at].to_vec()))?;
                    }
                    emit(event)?;
                    start = scan;
                }
            } else if tail.len() < MAX_APC && end.is_none_or(|i| i + 1 == tail.len()) {
                self.pending.extend_from_slice(tail);
                if at > start {
                    emit(Event::Data(bytes[start..at].to_vec()))?;
                }
                return Ok(());
            }
        }
        if start < bytes.len() {
            emit(Event::Data(bytes[start..].to_vec()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    fn packet(prefix: &[u8], path: &Path) -> Vec<u8> {
        let encoded = STANDARD.encode(path.as_os_str().as_encoded_bytes());
        [prefix, encoded.as_bytes(), b"\x1b\\"].concat()
    }

    const IMAGE: &[u8] = b"\x1b_Ga=T,f=32,s=1110,v=836,t=f,i=1,p=1,C=1,q=2;";

    #[test]
    fn browser_0134_explicit_default_layer_matches_the_implicit_layer() {
        let tmp = Path::new("/tmp");
        let file = tmp.join("terminal-browser-77835-2-1-7.rgba");
        let header = "\x1b_Ga=T,f=32,s=2034,v=1599,t=f,i=1,p=1,C=1,z=0,q=2;";
        for prefix in [header.to_owned(), header.replace("z=0,", "")] {
            let req = parse(&packet(prefix.as_bytes(), &file), tmp).unwrap();
            assert_eq!(req.size, Some((2034, 1599)));
            assert_eq!((req.daemon, req.session, req.slot), (77835, 2, 7));
            assert_eq!(req.path, file);
        }
        for flags in ["z=1", "z=-1", "z=0,z=0", "z=", "z=0,S=4", "z=0,t=t"] {
            let prefix = header.replace("z=0", flags);
            assert!(parse(&packet(prefix.as_bytes(), &file), tmp).is_none());
        }
    }

    #[test]
    fn one_daemon_can_probe_and_resize_independent_terminal_sessions() {
        let tmp = Path::new("/tmp");
        for session in [0, 1, 2, 53] {
            let request = |prefix: &[u8], generation, slot| {
                let path = tmp.join(format!(
                    "terminal-browser-1234-{session}-{generation}-{slot}.rgba"
                ));
                parse(&packet(prefix, &path), tmp)
            };
            let probe = request(PROBE, 0, 8).unwrap();
            assert_eq!(
                (probe.daemon, probe.session, probe.slot),
                (1234, session, 8)
            );
            assert!(request(PROBE, 1, 8).is_none());
            for generation in [0, 1, 23] {
                for slot in 0..SLOTS {
                    let image = request(IMAGE, generation, slot).unwrap();
                    assert_eq!(
                        (image.daemon, image.session, image.slot),
                        (1234, session, slot)
                    );
                }
            }
        }
    }

    #[test]
    fn only_the_expected_ring_names_and_exact_headers_are_candidates() {
        let tmp = Path::new("/tmp");
        let probe = tmp.join("terminal-browser-1234-0-0-8.rgba");
        let frame = tmp.join("terminal-browser-1234-0-0-7.rgba");
        assert!(parse(&packet(PROBE, &probe), tmp).is_some());
        assert_eq!(
            parse(&packet(IMAGE, &frame), tmp).unwrap().size,
            Some((1110, 836))
        );
        let resized = tmp.join("terminal-browser-1234-0-83-7.rgba");
        assert_eq!(parse(&packet(IMAGE, &resized), tmp).unwrap().slot, 7);
        assert!(parse(&packet(PROBE, &frame), tmp).is_none());
        assert!(parse(&packet(IMAGE, &probe), tmp).is_none());
        for p in [
            "/tmp/../terminal-browser-1234-0-0-7.rgba",
            "/tmp//terminal-browser-1234-0-0-7.rgba",
            "/tmp/terminal-browser-01234-0-0-7.rgba",
            "/tmp/terminal-browser-1234-01-0-7.rgba",
            "/tmp/terminal-browser-1234-+1-0-7.rgba",
            "/tmp/terminal-browser-1234--0-7.rgba",
            "/tmp/terminal-browser-1234-4294967296-0-7.rgba",
            "/tmp/terminal-browser-1234-0-0-7.rgba\0",
            "/tmp/terminal-browser-1234-0-0-9.rgba",
            "/tmp/terminal-browser-1234-0-0-7.rgba.extra",
            "/tmp/other/terminal-browser-1234-0-0-7.rgba",
            "/tmp/terminal-browser-1234-0-083-7.rgba",
            "/tmp/terminal-browser-1234-0-a-7.rgba",
            "/tmp/terminal-browser-1234-0-1-2-7.rgba",
            "/tmp/other.rgba",
        ] {
            assert!(parse(&packet(IMAGE, Path::new(p)), tmp).is_none());
        }
        for (before, after) in [
            ("s=1110", "s=8193"),
            ("s=1110", "s=0"),
            ("s=1110,v=836", "s=8192,v=2049"),
            ("f=32", "f=24"),
            ("q=2", "q=1"),
            ("t=f", "t=t"),
            ("t=f", "t=s"),
            ("p=1", "p=1,S=4"),
            ("i=1", "i=2"),
            ("a=T", "a=t"),
        ] {
            let prefix = std::str::from_utf8(IMAGE).unwrap().replace(before, after);
            assert!(parse(&packet(prefix.as_bytes(), &frame), tmp).is_none());
        }
    }

    #[test]
    fn retina_frames_use_the_same_bounds_as_the_vt() {
        let tmp = Path::new("/tmp");
        let frame = tmp.join("terminal-browser-1234-0-0-7.rgba");
        for (w, h, accepted) in [
            (3834, 2145, true),
            (5120, 2880, true),
            (8192, 2048, true),
            (8192, 2049, false),
            (10, 8193, false),
            (u32::MAX, u32::MAX, false),
        ] {
            let header = format!("\x1b_Ga=T,f=32,s={w},v={h},t=f,i=1,p=1,C=1,q=2;");
            assert_eq!(
                parse(&packet(header.as_bytes(), &frame), tmp).is_some(),
                accepted
            );
        }
    }

    #[test]
    fn frame_without_probe_cannot_authorize_an_unrelated_process() {
        let master = File::open("/dev/null").unwrap();
        let path = env::temp_dir().join(format!(
            "terminal-browser-{}-0-0-0.rgba",
            std::process::id()
        ));
        let bytes = packet(IMAGE, &path);
        let mut browser = Browser::default();
        assert!(browser.accept(&master, &bytes).is_none());
        assert!(browser.grant.is_none());
    }

    #[test]
    fn untrusted_stream_is_lossless_at_every_boundary() {
        let master = File::open("/dev/null").unwrap(); // not an authenticated local PTY
        let tmp = env::temp_dir();
        let mut data = b"text\x1b[?2026h".to_vec();
        data.extend(packet(PROBE, &tmp.join("terminal-browser-1234-0-0-8.rgba")));
        data.extend(packet(IMAGE, &tmp.join("terminal-browser-1234-0-0-7.rgba")));
        data.extend_from_slice(b"\x1b[?2026l\x1b_Ga=T,f=32,s=");
        data.extend([b'a'; MAX_APC + 1]);
        data.extend_from_slice(b"\x1b\\\x00\xff\x1b_G");
        for i in 0..=data.len() {
            let mut browser = Browser::default();
            let mut out = Vec::new();
            let mut collect = |event| {
                let Event::Data(bytes) = event else {
                    panic!("unexpected privileged frame")
                };
                out.extend(bytes);
                Ok(())
            };
            for part in [&data[..i], &data[i..]] {
                browser.feed(&master, part, &mut collect).unwrap();
                assert!(browser.pending.len() < MAX_APC);
            }
            browser.flush(collect).unwrap();
            assert_eq!(out, data);
        }
    }

    #[test]
    fn pinned_file_rejects_symlinks_hardlinks_and_unmapped_substitutes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("frame.rgba");
        let file = File::create_new(&path).unwrap();
        file.set_len(4096).unwrap();
        let link = root.join("link");
        symlink(&path, &link).unwrap();
        assert!(pin(&link).is_none());
        let alias = root.join("alias");
        symlink(&root, &alias).unwrap();
        assert!(pin(&alias.join("frame.rgba")).is_none());
        let hard = root.join("hard");
        fs::hard_link(&path, &hard).unwrap();
        assert!(pin(&path).is_none());
        fs::remove_file(hard).unwrap();
        let (pinned, meta) = pin(&path).unwrap();
        let pid = std::process::id() as i32;
        assert!(!mapped(pid, &path, &pinned, &meta));
        // SAFETY: this private fixture is a regular file of the requested
        // length. The mapping is never dereferenced and is unmapped below.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                4096,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        assert_ne!(ptr, libc::MAP_FAILED);
        assert!(mapped(pid, &path, &pinned, &meta));
        fs::rename(&path, root.join("old")).unwrap();
        File::create_new(&path).unwrap().set_len(4096).unwrap();
        let (other, meta) = pin(&path).unwrap();
        assert!(!mapped(pid, &path, &other, &meta));
        // SAFETY: ptr is the successful mapping created above.
        assert_eq!(unsafe { libc::munmap(ptr, 4096) }, 0);
    }
}
