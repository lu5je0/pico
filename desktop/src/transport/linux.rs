//! One worker owns the PTY master, the SSH processes and their lifetime.
//! The UI only enqueues input and wakes poll(2); it never waits on terminal I/O.
use super::{Event, Target};
use anyhow::{Context, Result, bail, ensure};
use async_channel::{Sender, TrySendError};
use std::{
    collections::VecDeque,
    env,
    ffi::{CStr, OsString},
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::{ffi::OsStrExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

type Size = libc::winsize;
fn size(cols: u16, rows: u16, width: u16, height: u16) -> Size {
    Size {
        ws_col: cols.max(1),
        ws_row: rows.max(1),
        ws_xpixel: width,
        ws_ypixel: height,
    }
}

enum Action {
    Input(Vec<u8>),
    Resize(Size),
}

#[derive(Default)]
struct State {
    local_pid: AtomicI32,
    closing: AtomicBool,
}

pub struct Pty {
    actions: mpsc::Sender<Action>,
    signal: File,
    state: Arc<State>,
}

impl Pty {
    pub fn spawn(
        target: &Target,
        cols: u16,
        rows: u16,
        width: u16,
        height: u16,
        events: Sender<Event>,
    ) -> Result<Self> {
        if let Target::Ssh { host, jump, relay } = target {
            super::ssh::validate(host, jump.as_ref(), relay)?;
        }
        let (actions, rx) = mpsc::channel();
        let signal = file(unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) })?;
        let wake = signal.try_clone()?;
        let state = Arc::new(State::default());
        let mut worker = Worker {
            actions: rx,
            wake,
            state: state.clone(),
            events,
            size: size(cols, rows, width, height),
        };
        let target = target.clone();
        thread::Builder::new()
            .name("pico-pty".into())
            .spawn(move || {
                let result = match target {
                    Target::Local { cwd } => worker.local(cwd.as_deref()),
                    Target::Ssh { host, jump, relay } => worker.ssh(&host, jump.as_ref(), &relay),
                };
                worker.state.local_pid.store(0, Ordering::Release);
                let reason = result.unwrap_or_else(|err| format!("{err:#}"));
                let _ = worker.emit(Event::Exit(reason));
                worker.state.closing.store(true, Ordering::Release);
            })?;
        Ok(Self {
            actions,
            signal,
            state,
        })
    }

    fn wake(&self) {
        // EAGAIN means at least one previous wake is still pending.
        let _ = (&self.signal).write_all(&1u64.to_ne_bytes());
    }

    pub fn write(&self, bytes: &[u8]) {
        if !bytes.is_empty() && self.actions.send(Action::Input(bytes.to_vec())).is_ok() {
            self.wake();
        }
    }

    pub fn resize(&self, cols: u16, rows: u16, width: u16, height: u16) {
        if self
            .actions
            .send(Action::Resize(size(cols, rows, width, height)))
            .is_ok()
        {
            self.wake();
        }
    }

    pub fn cwd(&self) -> Option<PathBuf> {
        let pid = self.state.local_pid.load(Ordering::Acquire);
        if pid <= 0 {
            return None;
        }
        fs::read_link(format!("/proc/{pid}/cwd"))
            .ok()
            .filter(|p| p.is_dir())
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.state.closing.store(true, Ordering::Release);
        self.wake();
    }
}

pub(super) struct Worker {
    actions: mpsc::Receiver<Action>,
    wake: File,
    state: Arc<State>,
    events: Sender<Event>,
    size: Size,
}

fn login_shell() -> PathBuf {
    if let Some(shell) = env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|s| s.is_absolute() && s.is_file())
    {
        return shell;
    }
    let mut buf = [0u8; 16384];
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut user = std::ptr::null_mut();
    // getpwuid_r points pw_shell into buf, so copy the path before returning.
    unsafe {
        if libc::getpwuid_r(
            libc::getuid(),
            entry.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut user,
        ) == 0
            && !user.is_null()
            && !(*user).pw_shell.is_null()
        {
            let path = PathBuf::from(std::ffi::OsStr::from_bytes(
                CStr::from_ptr((*user).pw_shell).to_bytes(),
            ));
            if path.is_absolute() {
                return path;
            }
        }
    }
    "/bin/sh".into()
}

fn file(fd: RawFd) -> io::Result<File> {
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn resize(master: &File, size: &Size) -> io::Result<()> {
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, size) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn open_pair(size: &Size) -> io::Result<(File, File)> {
    // TIOCGPTPEER opens the correct slave without a path lookup. Both ends
    // are close-on-exec from creation, including concurrent tab launches.
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    let master = file(unsafe { libc::posix_openpt(flags | libc::O_NONBLOCK) })?;
    let fd = master.as_raw_fd();
    if unsafe { libc::grantpt(fd) } < 0 || unsafe { libc::unlockpt(fd) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let slave = file(unsafe { libc::ioctl(fd, libc::TIOCGPTPEER, flags) })?;
    resize(&master, size)?;
    Ok((master, slave))
}

pub(super) struct Process(Child);
impl Process {
    pub(super) fn connect(
        mut cmd: Command,
        socket: &Path,
        deadline: Instant,
        mut on_wait: impl FnMut(u32) -> Result<()>,
    ) -> Result<Self> {
        ensure!(Instant::now() < deadline, "SSH 查询超时");
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = Self::start(&mut cmd, false)?;
        while !socket.exists() {
            ensure!(Instant::now() < deadline, "SSH 查询超时");
            ensure!(
                child.0.try_wait()?.is_none(),
                "无法无交互连接，请先在终端验证主机并登录"
            );
            on_wait(child.0.id())?;
            thread::sleep(Duration::from_millis(20));
        }
        Ok(child)
    }

    fn start(cmd: &mut Command, terminal: bool) -> Result<Self> {
        // The child is a new session leader. Only async-signal-safe operations
        // are allowed between fork and exec in a multithreaded GPUI process.
        unsafe {
            cmd.pre_exec(move || {
                if libc::setsid() < 0 || (terminal && libc::ioctl(0, libc::TIOCSCTTY, 0) < 0) {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(Self(cmd.spawn().context("无法启动终端进程")?))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(None)) {
            return;
        }
        // Kill only our own process group. The leader cannot be reused before
        // it is reaped. Closing the PTY also hangs up the foreground job.
        let group = -(self.0.id() as libc::pid_t);
        unsafe {
            libc::kill(group, libc::SIGHUP);
        }
        for _ in 0..15 {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        unsafe {
            libc::kill(group, libc::SIGKILL);
        }
        let _ = self.0.wait();
    }
}

pub(super) struct Terminal {
    master: File,
    process: Process,
}

impl Terminal {
    pub(super) fn process_id(&mut self) -> Result<u32> {
        ensure!(self.process.0.try_wait()?.is_none(), "自动认证未完成");
        Ok(self.process.0.id())
    }
}

impl Worker {
    pub(super) fn running(&self) -> Result<()> {
        ensure!(
            !self.state.closing.load(Ordering::Acquire) && !self.events.is_closed(),
            "会话已关闭"
        );
        Ok(())
    }

    pub(super) fn emit(&self, mut event: Event) -> Result<()> {
        loop {
            self.running()?;
            match self.events.try_send(event) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Closed(_)) => bail!("会话已关闭"),
                Err(TrySendError::Full(e)) => {
                    event = e;
                    thread::sleep(Duration::from_millis(3));
                }
            }
        }
    }

    fn local(&mut self, cwd: Option<&Path>) -> Result<String> {
        let shell = login_shell();
        let mut login = OsString::from("-");
        login.push(shell.file_name().context("本地登录 shell 路径无效")?);
        let mut cmd = Command::new(&shell);
        cmd.arg0(login);
        let home = env::var_os("HOME").map(PathBuf::from);
        if let Some(dir) = cwd.or(home.as_deref()) {
            cmd.current_dir(dir);
        }
        let mut tty = self.start(cmd)?;
        self.state
            .local_pid
            .store(tty.process.0.id() as i32, Ordering::Release);
        let status = self
            .interact(&mut tty, None, false)?
            .context("本地终端退出状态丢失")?;
        Ok(if status.success() {
            "本地会话已结束".into()
        } else {
            format!("本地 shell 已退出 · {status}")
        })
    }

    pub(super) fn start(&self, mut cmd: Command) -> Result<Terminal> {
        self.running()?;
        let (master, slave) = open_pair(&self.size).context("无法打开伪终端")?;
        cmd.env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env_remove("LINES")
            .env_remove("COLUMNS")
            .stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        let process = Process::start(&mut cmd, true)?;
        Ok(Terminal { master, process })
    }

    /// None means a private OpenSSH control socket is ready for multiplexing.
    pub(super) fn interact(
        &mut self,
        tty: &mut Terminal,
        socket: Option<&Path>,
        viewport: bool,
    ) -> Result<Option<ExitStatus>> {
        let mut decoder = super::viewport::Decoder::default();
        let mut pending = VecDeque::<u8>::new();
        let mut buf = [0u8; 32768];
        loop {
            self.running()?;
            if socket.is_some_and(Path::exists) {
                return Ok(None);
            }
            let mut fds = [
                libc::pollfd {
                    fd: tty.master.as_raw_fd(),
                    events: libc::POLLIN | if pending.is_empty() { 0 } else { libc::POLLOUT },
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.wake.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let timeout = if decoder.lone_escape() {
                20
            } else if socket.is_some() {
                30
            } else {
                250
            };
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
            if ready < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e.into());
            }
            if ready == 0 && decoder.lone_escape() {
                decoder.flush(|event| self.emit(event))?;
            }
            if fds[1].revents != 0 {
                let _ = self.wake.read(&mut buf);
                self.running()?;
                while let Ok(action) = self.actions.try_recv() {
                    match action {
                        Action::Input(v) => pending.extend(v),
                        Action::Resize(size) => {
                            self.size = size;
                            resize(&tty.master, &size)?;
                        }
                    }
                }
            }
            if fds[0].revents & libc::POLLOUT != 0 && !pending.is_empty() {
                match tty.master.write(pending.as_slices().0) {
                    Ok(n) => {
                        pending.drain(..n);
                    }
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::Interrupted
                            || e.raw_os_error() == Some(libc::EIO) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                match tty.master.read(&mut buf) {
                    Ok(0) => {}
                    Ok(n) => {
                        if viewport {
                            decoder.feed(&buf[..n], |event| self.emit(event))?;
                        } else {
                            self.emit(Event::Data(buf[..n].to_vec()))?;
                        }
                        continue; // Drain any final output before reporting the exit.
                    }
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::Interrupted =>
                    {
                        continue;
                    }
                    Err(e) if e.raw_os_error() == Some(libc::EIO) => {}
                    Err(e) => return Err(e.into()),
                }
                thread::sleep(Duration::from_millis(3));
            }
            if ready == 0 || fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                if let Some(status) = tty.process.0.try_wait()? {
                    decoder.flush(|event| self.emit(event))?;
                    return Ok(Some(status));
                }
            }
        }
    }

    /// Supplemental queries are best-effort. They never block the PTY reader.
    pub(super) fn query(&self, request: impl FnOnce() -> Result<Event> + Send + 'static) {
        let state = self.state.clone();
        let events = self.events.clone();
        let _ = thread::Builder::new()
            .name("pico-sessions".into())
            .spawn(move || {
                if !state.closing.load(Ordering::Acquire) {
                    if let Ok(event) = request() {
                        if !state.closing.load(Ordering::Acquire) {
                            let _ = events.try_send(event);
                        }
                    }
                }
            });
    }
}

/// Run a fixed, non-PTY mux request. Staging the script in anonymous RAM
/// avoids pipe deadlocks and prevents installer bytes reaching a password prompt.
pub(super) fn execute(
    owner: Option<&Worker>,
    cmd: Command,
    input: &[u8],
    deadline: Instant,
) -> Result<String> {
    Ok(
        String::from_utf8(communicate(owner, cmd, input, deadline)?)?
            .trim()
            .to_owned(),
    )
}
pub(super) fn communicate(
    owner: Option<&Worker>,
    mut cmd: Command,
    input: &[u8],
    deadline: Instant,
) -> Result<Vec<u8>> {
    if let Some(worker) = owner {
        worker.running()?;
    }
    ensure!(Instant::now() < deadline, "SSH 操作超时");
    if input.is_empty() {
        cmd.stdin(Stdio::null());
    } else if input.len() <= 4096 {
        // Passwords always fit in a single Linux PIPE_BUF write.
        cmd.stdin(Stdio::piped());
    } else {
        use std::io::Seek;
        let mut fd = file(unsafe { libc::memfd_create(c"pico".as_ptr(), libc::MFD_CLOEXEC) })?;
        fd.write_all(input)?;
        fd.rewind()?;
        cmd.stdin(fd);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = Process::start(&mut cmd, false)?;
    if let Some(mut pipe) = child.0.stdin.take() {
        pipe.write_all(input)?;
    }
    let mut out = child.0.stdout.take().context("无法读取 SSH 响应")?;
    let fd = out.as_raw_fd();
    if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut reply = Vec::new();
    loop {
        if let Some(worker) = owner {
            worker.running()?;
        }
        ensure!(Instant::now() < deadline, "SSH 操作超时");
        let mut buf = [0u8; 4096];
        match out.read(&mut buf) {
            Ok(0) => {
                if let Some(status) = child.0.try_wait()? {
                    ensure!(status.success(), "远程命令未成功");
                    return Ok(reply);
                }
            }
            Ok(n) => {
                ensure!(reply.len() + n <= 32768, "SSH 响应过长");
                reply.extend_from_slice(&buf[..n]);
                continue;
            }
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_geometry_and_descriptor_isolation() {
        let (master, slave) = open_pair(&size(80, 25, 800, 500)).unwrap();
        for fd in [&master, &slave] {
            let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
            assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
        }
        resize(&master, &size(109, 33, 1001, 778)).unwrap();
        let mut actual = size(0, 0, 0, 0);
        assert_eq!(
            unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCGWINSZ, &mut actual) },
            0
        );
        assert_eq!(
            (
                actual.ws_col,
                actual.ws_row,
                actual.ws_xpixel,
                actual.ws_ypixel
            ),
            (109, 33, 1001, 778)
        );
    }

    #[test]
    fn pipe_preserves_spaces_and_utf8() {
        let data = "  密码测试  ".as_bytes();
        let reply = communicate(
            None,
            Command::new("cat"),
            data,
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(reply, data);
    }
}
