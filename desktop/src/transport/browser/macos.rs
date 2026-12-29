use super::*;
use std::os::unix::fs::OpenOptionsExt;

unsafe extern "C" {
    fn pico_browser_cli(master: i32, daemon: i32) -> i32;
    fn pico_browser_owner(master: i32, cli: i32, daemon: i32, fd: i32, times: *mut u64) -> i32;
    fn pico_browser_mapped(pid: i32, fd: i32) -> bool;
    fn pico_browser_can_inspect(pid: i32) -> bool;
}

pub(super) struct Owner {
    cli: i32,
    pub(super) daemon: i32,
    tty: i32,
    starts: [u64; 2],
}

impl Owner {
    pub(super) fn authorize(master: &File, daemon: i32) -> Option<Self> {
        // SAFETY: all fds are borrowed and the array is live for this call.
        let cli = unsafe { pico_browser_cli(master.as_raw_fd(), daemon) };
        if cli <= 1 {
            return None;
        }
        let mut starts = [0; 2];
        let tty =
            unsafe { pico_browser_owner(master.as_raw_fd(), cli, daemon, -1, starts.as_mut_ptr()) };
        if tty < 0 {
            return None;
        }
        Some(Self {
            cli,
            daemon,
            tty,
            starts,
        })
    }

    pub(super) fn can_inspect(&self, _: &File) -> bool {
        // SAFETY: libproc only queries mapping metadata for the paired daemon.
        unsafe { pico_browser_can_inspect(self.daemon) }
    }

    pub(super) fn live(&self, master: &File) -> bool {
        let mut starts = self.starts;
        // SAFETY: the tty number belongs to the daemon. libproc only inspects
        // it, and the process timestamps are read from this two-element array.
        unsafe {
            pico_browser_owner(
                master.as_raw_fd(),
                self.cli,
                self.daemon,
                self.tty,
                starts.as_mut_ptr(),
            ) == self.tty
        }
    }
}

pub(super) fn pin(path: &Path) -> Option<(File, Metadata)> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file() && meta.uid() == unsafe { libc::geteuid() } && meta.nlink() == 1)
        .then_some((file, meta))
}

pub(super) fn mapped(daemon: i32, _: &Path, file: &File, _: &Metadata) -> bool {
    // SAFETY: the descriptor remains pinned for the duration of the check.
    unsafe { pico_browser_mapped(daemon, file.as_raw_fd()) }
}
