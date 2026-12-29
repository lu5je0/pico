//! Local terminal-browser 0.11.1 only. A PTY is untrusted even in a local
//! shell (it can run ssh). Merely printing a path must never grant access.
//! Anything unknown stays byte-for-byte intact for the file-disabled VT.
use super::Event;
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    env,
    ffi::CString,
    fs::{self, File, Metadata},
    io::{BufRead, BufReader, Read},
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
};

const PROBE: &[u8] = b"\x1b_Gi=300,a=q,t=f,f=32,s=1,v=1;";
const DIRECT_PROBE: &[u8] = b"\x1b_Gi=300,a=q,t=d,f=32,s=1,v=1;AAAAAA==\x1b\\";
const FRAME: &[u8] = b"\x1b_Ga=T,f=32,s=";
const MAX_APC: usize = 512;
const MAX_BYTES: u64 = 24 * 1024 * 1024;
const SLOTS: usize = 8;

#[derive(Debug)]
pub struct BrowserFrame {
    file: File, // O_PATH pins one verified inode until the renderer consumes it.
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

struct Grant {
    cli: i32,
    daemon: i32,
    processes: [File; 2],
    executable: PathBuf,
    slave: PathBuf,
    daemon_tty: PathBuf,
    slots: [Option<File>; SLOTS],
}

fn decimal(s: &str) -> Option<u32> {
    let n: u32 = s.parse().ok()?;
    (n > 0 && s.as_bytes()[0] != b'0' && s.as_bytes()[0].is_ascii_digit()).then_some(n)
}

// Only accept the exact media, IDs and flags emitted by this version.
// A probe never causes any file content to be read.
struct Request {
    daemon: i32,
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
        let (height, encoded) = rest.split_once(",t=f,i=1,p=1,C=1,q=2;")?;
        let (w, h) = (decimal(width)?, decimal(height)?);
        if w > 8192 || h > 8192 || u64::from(w) * u64::from(h) * 4 > MAX_BYTES {
            return None;
        }
        (Some((w, h)), encoded.as_bytes())
    };
    let path = String::from_utf8(STANDARD.decode(encoded).ok()?).ok()?;
    let name = Path::new(&path).file_name()?.to_str()?;
    let (pid, ring) = name
        .strip_prefix("terminal-browser-")?
        .strip_suffix(".rgba")?
        .split_once("-0-")?;
    // A resized viewport creates another numbered ring for the same daemon.
    // Only the original capability probe can establish a grant.
    let (generation, slot) = ring.split_once('-')?;
    if generation != "0" && (size.is_none() || decimal(generation).is_none()) {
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
        slot,
        size,
        path: path.into(),
    })
}

// Resolve one executable on the launcher's existing PATH. This deliberately
// recognizes only the immutable Nix layout tested with this protocol.
fn installed() -> Option<PathBuf> {
    let wrapper = env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join("terminal-browser"))
        .find(|exe| exe.is_file())?
        .canonicalize()
        .ok()?;
    let store = wrapper.parent()?.parent()?;
    let name = store.strip_prefix("/nix/store").ok()?.to_str()?;
    let hash = name.strip_suffix("-terminal-browser-0.11.1")?;
    if hash.len() != 32
        || !hash
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || wrapper != store.join("bin/terminal-browser")
    {
        return None;
    }
    Some(store.join("lib/terminal-browser/electron/pixel"))
}

// Electron rewrites the daemon's argv to a single process title. The
// foreground CLI keeps its original NUL-separated arguments.
fn launcher_prefix(executable: &Path, daemon: bool) -> Option<String> {
    let base = executable.parent()?.parent()?;
    let exe = executable.display();
    Some(if daemon {
        let main = base.join("browser/dist/main.js");
        format!("{exe} --daemon {}\0", main.display())
    } else {
        let main = base.join("cli/dist/main.js");
        format!("{exe}\0{}\0", main.display())
    })
}

fn process(pid: i32, executable: &Path, daemon: bool) -> Option<()> {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    if fs::read_link(proc.join("exe")).ok()? != executable
        || proc.metadata().ok()?.uid() != unsafe { libc::geteuid() }
    {
        return None;
    }
    let expected = launcher_prefix(executable, daemon)?;
    // Only inspect the fixed launcher prefix, never the URL or environment.
    let mut bytes = vec![0; expected.len()];
    File::open(proc.join("cmdline"))
        .ok()?
        .read_exact(&mut bytes)
        .ok()?;
    (bytes == expected.as_bytes()).then_some(())
}

// Pin both process identities. A reused PID, even of another terminal-browser
// instance, must never inherit a previous session's authorization.
fn pidfd(pid: i32) -> Option<File> {
    // SAFETY: pidfd_open accepts an integer PID and zero flags.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
    if fd < 0 {
        return None;
    }
    // SAFETY: pidfd_open returned an owned descriptor.
    Some(unsafe { File::from_raw_fd(fd as RawFd) })
}

fn slave(master: &File) -> Option<PathBuf> {
    let mut n: libc::c_uint = 0;
    // SAFETY: the Linux PTY ioctl writes exactly one unsigned integer.
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCGPTN, &mut n) } != 0 {
        return None;
    }
    Some(format!("/dev/pts/{n}").into())
}

// Never follow a symlink, even in an ancestor. O_PATH cannot open device
// drivers, block on a FIFO or read contents. There is no open(2) fallback.
fn pin(path: &Path) -> Option<(File, Metadata)> {
    let path = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: open_how is a Linux integer-only ABI structure.
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_PATH | libc::O_CLOEXEC | libc::O_NOFOLLOW) as u64;
    how.resolve = libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_MAGICLINKS;
    // SAFETY: both pointers are valid and the kernel gets the exact struct size.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            path.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: openat2 returned an owned descriptor.
    let file = unsafe { File::from_raw_fd(fd as RawFd) };
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.nlink() != 1 {
        return None;
    }
    Some((file, meta))
}

// /proc/PID/maps reports the mount device. fstat on btrfs instead
// returns a synthetic subvolume device. Look up the pinned mount by ID.
fn mount_device(file: &File) -> Option<(u32, u32)> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd())).ok()?;
    let id = info
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))?
        .trim();
    let mounts = File::open("/proc/self/mountinfo").ok()?;
    for row in BufReader::new(mounts.take(1024 * 1024)).split(b'\n') {
        let row = row.ok()?;
        let mut fields = row.split(|b| *b == b' ');
        if fields.next() == Some(id.as_bytes()) {
            let (major, minor) = std::str::from_utf8(fields.nth(1)?).ok()?.split_once(':')?;
            return Some((major.parse().ok()?, minor.parse().ok()?));
        }
    }
    None
}

// The daemon closes the file descriptor after mmap. Require its actual
// writable shared mapping of this exact device, inode, offset and pathname.
fn mapped(daemon: i32, path: &Path, pinned: &File, meta: &Metadata) -> bool {
    let Some((major, minor)) = mount_device(pinned) else {
        return false;
    };
    let Ok(file) = File::open(format!("/proc/{daemon}/maps")) else {
        return false;
    };
    let mut maps = Vec::new();
    if file.take(4 * 1024 * 1024).read_to_end(&mut maps).is_err() {
        return false;
    }
    let tail = format!(" rw-s 00000000 {major:02x}:{minor:02x} {}", meta.ino());
    let wanted = path.as_os_str().as_encoded_bytes();
    maps.split_inclusive(|b| *b == b'\n').any(|line| {
        let Some(line) = line.strip_suffix(b"\n").filter(|s| s.ends_with(wanted)) else {
            return false;
        };
        let Some(space) = line.iter().position(|&b| b == b' ') else {
            return false;
        };
        let (range, rest) = line.split_at(space);
        let Some(name) = rest
            .strip_prefix(tail.as_bytes())
            .and_then(|v| v.strip_prefix(b" "))
        else {
            return false;
        };
        if name.trim_ascii_start() != wanted {
            return false;
        }
        let Some((start, end)) = std::str::from_utf8(range)
            .ok()
            .and_then(|s| s.split_once('-'))
        else {
            return false;
        };
        match (u64::from_str_radix(start, 16), u64::from_str_radix(end, 16)) {
            (Ok(a), Ok(b)) => b.saturating_sub(a) >= meta.len(),
            _ => false,
        }
    })
}

impl Grant {
    fn authorize(master: &File, req: &Request) -> Option<Self> {
        // SAFETY: master is a borrowed, live PTY descriptor.
        let cli = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
        if cli <= 1 {
            return None;
        }
        let processes = [pidfd(cli)?, pidfd(req.daemon)?];
        let executable = installed()?;
        // The foreground CLI accepts both "open URL" and a bare URL.
        process(cli, &executable, false)?;
        process(req.daemon, &executable, true)?;
        let slave = slave(master)?;
        let daemon_tty = fs::read_dir(format!("/proc/{}/fd", req.daemon))
            .ok()?
            .take(4096)
            .flatten()
            .map(|e| e.path())
            .find(|fd| fs::read_link(fd).ok().as_ref() == Some(&slave))?;
        let grant = Self {
            cli,
            daemon: req.daemon,
            processes,
            executable,
            slave,
            daemon_tty,
            slots: Default::default(),
        };
        // Preflight the same kernel interfaces needed for a real frame
        // before responding to the capability probe. Never read its file.
        let (probe, meta) = pin(&req.path)?;
        mount_device(&probe)?;
        File::open(format!("/proc/{}/maps", req.daemon)).ok()?;
        (meta.len() == 4 && matches!(meta.mode() & 0o7777, 0o600 | 0o644) && grant.live(master))
            .then_some(grant)
    }

    fn live(&self, master: &File) -> bool {
        let mut fds = self.processes.each_ref().map(|p| libc::pollfd {
            fd: p.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        // SAFETY: both descriptors and the array are live, and poll never blocks.
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, 0) } != 0 {
            return false;
        }
        // SAFETY: tcgetpgrp has no output buffer and does not retain master.
        (unsafe { libc::tcgetpgrp(master.as_raw_fd()) } == self.cli)
            && fs::read_link(format!("/proc/{}/exe", self.cli))
                .ok()
                .as_ref()
                == Some(&self.executable)
            && fs::read_link(format!("/proc/{}/fd/0", self.cli))
                .ok()
                .as_ref()
                == Some(&self.slave)
            && fs::read_link(format!("/proc/{}/exe", self.daemon))
                .ok()
                .as_ref()
                == Some(&self.executable)
            && fs::read_link(&self.daemon_tty).ok().as_ref() == Some(&self.slave)
    }

    fn frame(&mut self, master: &File, req: &Request) -> Option<BrowserFrame> {
        let (width, height) = req.size?;
        if req.daemon != self.daemon || !self.live(master) {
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
            if !mapped(self.daemon, &req.path, &file, &meta) || !self.live(master) {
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
        if request.size.is_none() {
            self.grant = Grant::authorize(master, &request);
            self.grant.as_ref()?;
            return Some(Event::Data(DIRECT_PROBE.to_vec()));
        }
        self.grant
            .as_mut()?
            .frame(master, &request)
            .map(Event::Browser)
    }

    pub(super) fn feed(
        &mut self,
        master: &File,
        bytes: &[u8],
        mut emit: impl FnMut(Event) -> Result<()>,
    ) -> Result<()> {
        // Release cached file references when the CLI exits or loses the
        // foreground job (including shell commands that start an SSH client).
        if self.grant.as_ref().is_some_and(|g| !g.live(master)) {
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
    use std::os::unix::fs::symlink;

    #[test]
    fn launcher_matches_electron_process_title_and_cli_argv() {
        let exe = Path::new("/tb/electron/pixel");
        assert_eq!(
            launcher_prefix(exe, true).unwrap(),
            "/tb/electron/pixel --daemon /tb/browser/dist/main.js\0"
        );
        assert_eq!(
            launcher_prefix(exe, false).unwrap(),
            "/tb/electron/pixel\0/tb/cli/dist/main.js\0"
        );
    }

    fn packet(prefix: &[u8], path: &Path) -> Vec<u8> {
        let encoded = STANDARD.encode(path.as_os_str().as_encoded_bytes());
        [prefix, encoded.as_bytes(), b"\x1b\\"].concat()
    }

    const IMAGE: &[u8] = b"\x1b_Ga=T,f=32,s=1110,v=836,t=f,i=1,p=1,C=1,q=2;";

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
            ("s=1110", "s=8192"),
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
        let path = dir.path().join("frame.rgba");
        let file = File::create_new(&path).unwrap();
        file.set_len(4096).unwrap();
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(pin(&link).is_none());
        let alias = dir.path().join("alias");
        symlink(dir.path(), &alias).unwrap();
        assert!(pin(&alias.join("frame.rgba")).is_none());
        let hard = dir.path().join("hard");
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
        fs::rename(&path, dir.path().join("old")).unwrap();
        File::create_new(&path).unwrap().set_len(4096).unwrap();
        let (other, meta) = pin(&path).unwrap();
        assert!(!mapped(pid, &path, &other, &meta));
        // SAFETY: ptr is the successful mapping created above.
        assert_eq!(unsafe { libc::munmap(ptr, 4096) }, 0);
    }
}
