use super::*;
use std::{
    ffi::CString,
    fs,
    io::{BufRead, BufReader, Read},
    os::fd::FromRawFd,
};

pub(super) struct Owner {
    cli: i32,
    pub(super) daemon: i32,
    processes: [File; 2],
    executable: PathBuf,
    slave: PathBuf,
    daemon_tty: PathBuf,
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
pub(super) fn pin(path: &Path) -> Option<(File, Metadata)> {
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
pub(super) fn mapped(daemon: i32, path: &Path, pinned: &File, meta: &Metadata) -> bool {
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

impl Owner {
    pub(super) fn authorize(master: &File, req: &Request) -> Option<Self> {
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
        };
        // Preflight the same kernel interfaces needed for a real frame
        // before responding to the capability probe. Never read its file.
        let (probe, meta) = pin(&req.path)?;
        mount_device(&probe)?;
        File::open(format!("/proc/{}/maps", req.daemon)).ok()?;
        (meta.len() == 4 && matches!(meta.mode() & 0o7777, 0o600 | 0o644) && grant.live(master))
            .then_some(grant)
    }

    pub(super) fn live(&self, master: &File) -> bool {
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
