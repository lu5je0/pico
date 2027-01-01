//! One worker owns the PTY master, the SSH processes and their lifetime.
//! The UI only enqueues input and wakes poll(2); it never waits on terminal I/O.
use super::{
    Event, ExitReason, Relay, Target, control, local,
    transfer::{Filter, Scope},
};
use anyhow::{Context, Result, ensure};
use async_channel::Sender;
use std::{
    collections::VecDeque,
    env,
    ffi::{CStr, OsString},
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::{ffi::OsStrExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, AtomicI32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const TERMINFO: &[u8] = include_bytes!("../../../server/assets/relay/terminfo.sh");
pub(super) const COMPAT_TERM: &str = "xterm-256color";

/// A private, non-interactive channel installs only in the authenticated
/// user's home. Never copy the remote stdout into an environment variable.
pub(super) fn prepare_term(worker: Option<&Worker>, cmd: Command) -> &'static str {
    match execute(
        worker,
        cmd,
        TERMINFO,
        Instant::now() + Duration::from_secs(5),
    ) {
        Ok(reply) if reply.lines().last() == Some("xterm-pico") => "xterm-pico",
        _ => COMPAT_TERM,
    }
}

pub(super) fn local_term() -> &'static str {
    static READY: AtomicBool = AtomicBool::new(false);
    if READY.load(Ordering::Relaxed) {
        return "xterm-pico";
    }
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-s");
    let term = prepare_term(None, cmd);
    if term == "xterm-pico" {
        READY.store(true, Ordering::Relaxed);
    }
    term
}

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
    Choose(u64, Result<Option<PathBuf>>),
    Cancel(u64),
}

#[derive(Default)]
struct State {
    local_pid: AtomicI32,
    local_master: OnceLock<Weak<File>>,
    closing: AtomicBool,
    end_session: AtomicBool,
    output_paused: AtomicBool,
}

pub struct Pty {
    thread: Option<thread::JoinHandle<()>>,
    events: async_channel::WeakSender<Event>,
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
        let (signal, wake) = wake_pair()?;
        let state = Arc::new(State::default());
        let mut worker = Worker {
            actions: rx,
            wake,
            state: state.clone(),
            events: events.clone(),
            size: size(cols, rows, width, height),
            control: None,
            parent: None,
        };
        let target = target.clone();
        let thread = thread::Builder::new()
            .name("pico-pty".into())
            .spawn(move || {
                let result = match target {
                    Target::Mux { link, cwd } => worker.mux_shell(&link, &cwd),
                    Target::Local { cwd, relay, launch } => {
                        worker.local(cwd.as_deref(), &relay, launch)
                    }
                    Target::Ssh { host, jump, relay } => worker.ssh(&host, jump.as_ref(), &relay),
                };
                worker.state.local_pid.store(0, Ordering::Release);
                let reason = result.unwrap_or_else(|err| ExitReason::Failed(format!("{err:#}")));
                let _ = worker.emit(Event::Exit(reason));
                worker.state.closing.store(true, Ordering::Release);
            })?;
        Ok(Self {
            thread: Some(thread),
            events: events.downgrade(),
            actions,
            signal,
            state,
        })
    }

    /// Only the UI owner can request termination. Transport loss, reconnects
    /// and a killed client must never be interpreted as a stop command.
    pub fn end(mut self) -> thread::JoinHandle<()> {
        self.state.end_session.store(true, Ordering::Release);
        if let Some(events) = self.events.upgrade() {
            events.close();
        }
        // Drop wakes poll even when the PTY has no pending output.
        self.thread.take().expect("PTY worker")
    }

    fn wake(&self) {
        // EAGAIN means at least one previous wake is still pending.
        let _ = (&self.signal).write_all(&1u64.to_ne_bytes());
    }

    /// Wake a reader waiting for the renderer without a syscall on every frame.
    pub fn output_drained(&self) {
        if self.state.output_paused.swap(false, Ordering::AcqRel) {
            self.wake()
        }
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

    pub fn choose_file(&self, id: u64, path: Result<Option<PathBuf>>) {
        if self.actions.send(Action::Choose(id, path)).is_ok() {
            self.wake();
        }
    }
    pub fn cancel_transfer(&self, id: u64) {
        if self.actions.send(Action::Cancel(id)).is_ok() {
            self.wake();
        }
    }
    pub fn cwd(&self) -> Option<PathBuf> {
        let pid = match self.state.local_master.get() {
            Some(master) => shell_pid(master.upgrade()?.as_ref()),
            None => self.state.local_pid.load(Ordering::Acquire),
        };
        if pid <= 0 {
            return None;
        }
        process_cwd(pid).filter(|p| p.is_absolute() && p.is_dir())
    }
}

// forkpty makes the login shell the session leader. Resolve it on demand:
// the attach ACK may arrive before the child has acquired the controlling
// terminal. A foreground editor's working directory is not the shell's.
fn shell_pid(master: &File) -> libc::pid_t {
    #[cfg(target_os = "linux")]
    unsafe {
        libc::tcgetsid(master.as_raw_fd())
    }
    #[cfg(target_os = "macos")]
    unsafe {
        let group = libc::tcgetpgrp(master.as_raw_fd());
        if group > 0 { libc::getsid(group) } else { -1 }
    }
}

#[cfg(target_os = "linux")]
fn process_cwd(pid: libc::pid_t) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(target_os = "macos")]
fn process_cwd(pid: libc::pid_t) -> Option<PathBuf> {
    // Darwin has no procfs. Copy only the bounded, NUL-terminated cwd field.
    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let len = std::mem::size_of_val(&info) as libc::c_int;
    let received = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            len,
        )
    };
    if received != len {
        return None;
    }
    let info = unsafe { info.assume_init() };
    let path = info.pvi_cdir.vip_path.as_flattened();
    let end = path.iter().position(|&b| b == 0)?;
    let bytes = path[..end].iter().map(|&b| b as u8).collect::<Vec<_>>();
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&bytes)))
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
    control: Option<control::Endpoint>,
    parent: Option<control::Response>,
}

fn login_command(shell: &Path) -> Result<Command> {
    let name = shell.file_name().context("本地登录 shell 路径无效")?;
    if name == "zsh" {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", super::SHELL_LOGIN, "pico", ""])
            .env("SHELL", shell);
        return Ok(cmd);
    }
    let mut login = OsString::from("-");
    login.push(name);
    let mut cmd = Command::new(shell);
    cmd.arg0(login);
    Ok(cmd)
}

pub(crate) fn login_shell() -> PathBuf {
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
    if cfg!(target_os = "macos") {
        "/bin/zsh".into()
    } else {
        "/bin/sh".into()
    }
}

fn file(fd: RawFd) -> io::Result<File> {
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

#[cfg(target_os = "linux")]
pub(super) fn wake_pair() -> io::Result<(File, File)> {
    let signal = file(unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) })?;
    let wake = signal.try_clone()?;
    Ok((signal, wake))
}

#[cfg(target_os = "macos")]
pub(super) fn wake_pair() -> io::Result<(File, File)> {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    // The queue is authoritative. A full socket already wakes poll(2).
    let (signal, wake) = UnixStream::pair()?;
    signal.set_nonblocking(true)?;
    wake.set_nonblocking(true)?;
    Ok((
        File::from(OwnedFd::from(signal)),
        File::from(OwnedFd::from(wake)),
    ))
}

fn nonblocking(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn resize(master: &File, size: &Size) -> io::Result<()> {
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, size) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn open_pair(size: &Size) -> io::Result<(File, File)> {
    // Both ends are close-on-exec from creation, even during concurrent launches.
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    #[cfg(target_os = "linux")]
    let master = file(unsafe { libc::posix_openpt(flags | libc::O_NONBLOCK) })?;
    #[cfg(target_os = "macos")]
    let master = file(unsafe { libc::open(c"/dev/ptmx".as_ptr(), flags) })?;
    let fd = master.as_raw_fd();
    if unsafe { libc::grantpt(fd) } < 0 || unsafe { libc::unlockpt(fd) } < 0 {
        return Err(io::Error::last_os_error());
    }
    #[cfg(target_os = "linux")]
    let slave = file(unsafe { libc::ioctl(fd, libc::TIOCGPTPEER, flags) })?;
    #[cfg(target_os = "macos")]
    let slave = {
        // Darwin's TIOCPTYGNAME returns the slave path in a 128-byte buffer.
        // ptsname() instead uses shared storage and races concurrent tab opens.
        let mut path = [0 as libc::c_char; 128];
        if unsafe { libc::ioctl(fd, libc::TIOCPTYGNAME as _, path.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if !path.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "无效的伪终端路径",
            ));
        }
        nonblocking(fd)?;
        file(unsafe { libc::open(path.as_ptr(), flags | libc::O_NOFOLLOW) })?
    };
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
                if libc::setsid() < 0 || (terminal && libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0) {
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

/// Linux PTYs often split a graphics frame into 4095-byte reads. Coalesce
/// only bytes immediately available on the nonblocking master. A command
/// echo never waits for another byte, and the fixed cap keeps input responsive.
fn read_ready(master: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut used = 0;
    while used < buf.len() {
        match master.read(&mut buf[used..]) {
            Ok(0) => break,
            Ok(n) => used += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if used > 0
                    && (e.kind() == io::ErrorKind::WouldBlock
                        || e.raw_os_error() == Some(libc::EIO)) =>
            {
                break;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(used)
}

// A persistent socket reports EOF itself. Only a direct child or mux
// needs periodic status checks. Transfer deadlines also apply when idle.
fn poll_timeout(
    persistent: bool,
    mux: bool,
    paused: bool,
    partial: bool,
    transfer: Option<Duration>,
) -> i32 {
    let limit = if paused {
        Some(8) // Non-UI consumers may not signal output_drained.
    } else if partial {
        Some(20)
    } else if mux {
        Some(30)
    } else if persistent {
        None
    } else {
        Some(250)
    };
    let deadline = transfer.map(|t| t.as_nanos().div_ceil(1_000_000) as i32);
    limit.into_iter().chain(deadline).min().unwrap_or(-1)
}

impl Worker {
    pub(super) fn ending(&self) -> bool {
        self.state.end_session.load(Ordering::Acquire)
    }

    pub(super) fn running(&self) -> Result<()> {
        ensure!(
            !self.state.closing.load(Ordering::Acquire) && !self.events.is_closed(),
            "会话已关闭"
        );
        Ok(())
    }

    pub(super) fn emit(&self, event: Event) -> Result<()> {
        self.running()?;
        // This runs on the PTY worker, never on the UI thread. The bounded
        // channel wakes a blocked writer as soon as the renderer has space.
        self.events
            .send_blocking(event)
            .map_err(|_| anyhow::anyhow!("会话已关闭"))
    }

    fn local(
        &mut self,
        cwd: Option<&Path>,
        relay: &Relay,
        launch: Option<Box<control::Launch>>,
    ) -> Result<ExitReason> {
        self.running()?;
        let id = match relay {
            Relay::Auto(id) | Relay::Resume(id) => Some(id.clone()),
            Relay::Off => Some(super::session_id()),
            _ => None,
        };
        if let Some(id) = id {
            match control::Endpoint::bind(id) {
                Ok(endpoint) => self.control = Some(endpoint),
                Err(err) => eprintln!("无法打开本地控制接口 · {err:#}"),
            }
        }
        match relay {
            Relay::Off => {}
            Relay::End(id) => {
                local::stop_local(id)?;
                return Ok(ExitReason::LocalEnded);
            }
            Relay::Auto(id) | Relay::Resume(id) => {
                let resuming = matches!(relay, Relay::Resume(_));
                match local::attach(id, resuming, cwd, &self.size, true) {
                    Ok(link) => {
                        // Install the close path before notifying the UI. A tab can be
                        // closed while its attach acknowledgement is still in flight.
                        let result = (|| {
                            let master = link.tty.map(Arc::new);
                            if let Some(tty) = &master {
                                let _ = self.state.local_master.set(Arc::downgrade(tty));
                            }
                            self.emit(Event::Persistent(id.clone(), None))?;
                            // Pre-descriptor Darwin daemons identify the shell only
                            // in their listing. Keep that protocol scoped to them.
                            #[cfg(target_os = "macos")]
                            if master.is_none()
                                && let Ok(rows) = local::discover_local()
                            {
                                if let Some(row) = rows.iter().find(|r| &r.id == id) {
                                    self.state
                                        .local_pid
                                        .store(row.pid as i32, Ordering::Release);
                                }
                                self.emit(Event::Sessions(rows))?;
                            }
                            link.socket.set_nonblocking(true)?;
                            let mut stream = File::from(std::os::fd::OwnedFd::from(link.socket));
                            self.pump(&mut stream, None, None, Scope::Viewport)?;
                            Ok(ExitReason::LocalEnded)
                        })();
                        if self.ending()
                            && let Err(err) = local::stop_local(id)
                        {
                            eprintln!("结束本地会话失败 · {err:#}");
                        }
                        return result;
                    }
                    Err(e) if resuming => return Err(e),
                    Err(e) => {
                        // Only new sessions may fall back. Never replace a missing PTY.
                        self.emit(Event::Data(
                            format!("\x1b[33m本地持久化不可用 · {e}，本次使用普通终端\x1b[0m\r\n")
                                .into_bytes(),
                        ))?;
                    }
                }
            }
            Relay::Install(_) => anyhow::bail!("本地持久化无需安装"),
            Relay::JoinJump(_) => anyhow::bail!("跳板会话需要 SSH"),
        }
        self.running()?;
        if let Some(program) = launch {
            ensure!(!program.response.disconnected(), "调用方已取消");
            let cmd = program.command();
            if program.wait {
                self.parent = Some(program.response);
            }
            return self.direct(cmd, cwd, true);
        }
        self.direct(login_command(&login_shell())?, cwd, false)
    }

    fn direct(
        &mut self,
        mut cmd: Command,
        cwd: Option<&Path>,
        program: bool,
    ) -> Result<ExitReason> {
        #[cfg(target_os = "macos")]
        if env::var_os("LANG").is_none() {
            cmd.env("LANG", "en_US.UTF-8");
        }
        let home = env::var_os("HOME").map(PathBuf::from);
        if let Some(dir) = cwd.or(home.as_deref()) {
            cmd.current_dir(dir);
        }
        let mut tty = self.start_with_term(cmd, local_term())?;
        if program {
            self.emit(Event::ProgramStarted)?;
        }
        self.state
            .local_pid
            .store(tty.process.0.id() as i32, Ordering::Release);
        let Some(status) = self.interact(&mut tty, None, Scope::Local)? else {
            return Ok(ExitReason::LocalEnded);
        };
        if let Some(parent) = self.parent.take() {
            use std::os::unix::process::ExitStatusExt;
            let code = status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(1));
            parent.reply(&serde_json::json!({"exit":code}));
        }
        Ok(if status.success() {
            ExitReason::LocalEnded
        } else {
            ExitReason::ShellExited(status)
        })
    }

    pub(super) fn start(&self, cmd: Command) -> Result<Terminal> {
        self.start_with_term(cmd, COMPAT_TERM)
    }

    pub(super) fn start_with_term(&self, mut cmd: Command, term: &str) -> Result<Terminal> {
        self.running()?;
        let (master, slave) = open_pair(&self.size).context("无法打开伪终端")?;
        cmd.env_remove(control::ENV).env_remove("PICO_BIN");
        if let Some(endpoint) = &self.control {
            control::local_env(&mut cmd)?;
            cmd.env(control::ENV, &endpoint.path);
        }
        cmd.env("TERM", term)
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "pico")
            .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"))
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
        scope: Scope,
    ) -> Result<Option<ExitStatus>> {
        self.pump(&mut tty.master, Some(&mut tty.process), socket, scope)
    }

    // A local persistent session replaces the PTY descriptor with a stream.
    // Keep the same single poll loop, wakeups, bounded UI queue and filters.
    fn pump(
        &mut self,
        io_fd: &mut File,
        mut process: Option<&mut Process>,
        socket: Option<&Path>,
        scope: Scope,
    ) -> Result<Option<ExitStatus>> {
        let persistent_local = process.is_none();
        let mut frames = local::Frames::default();
        let mut decoder = super::viewport::Decoder::default();
        let mut filter = Filter::new(scope);
        let mut deferred = VecDeque::new();
        let mut pending = VecDeque::<u8>::new();
        let mut buf = [0u8; 32768];
        loop {
            self.running()?;
            if socket.is_some_and(Path::exists) {
                return Ok(None);
            }
            filter.tick(&mut pending);
            // Stop reading *output* if the UI falls behind, but keep servicing
            // keystrokes and resizes (especially Ctrl+C). At most one PTY
            // read can be deferred. Never reorder file/viewport events.
            deferred.extend(filter.drain());
            while let Some(event) = deferred.pop_front() {
                match self.events.try_send(event) {
                    Ok(()) => {}
                    Err(async_channel::TrySendError::Closed(_)) => anyhow::bail!("会话已关闭"),
                    Err(async_channel::TrySendError::Full(event)) => {
                        deferred.push_front(event);
                        self.state.output_paused.store(true, Ordering::Release);
                        if self.events.is_full() {
                            break;
                        }
                        self.state.output_paused.store(false, Ordering::Release);
                    }
                }
            }
            let paused = !deferred.is_empty();
            let writes = !pending.is_empty() || !frames.is_empty();
            let mut fds = [
                libc::pollfd {
                    fd: if paused && !writes {
                        -1
                    } else {
                        io_fd.as_raw_fd()
                    },
                    events: (if paused { 0 } else { libc::POLLIN })
                        | if writes { libc::POLLOUT } else { 0 },
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.wake.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.control.as_mut().map_or(-1, control::Endpoint::fd),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.parent.as_ref().map_or(-1, control::Response::fd),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let timeout = poll_timeout(
                persistent_local,
                socket.is_some(),
                paused,
                decoder.lone_escape(),
                filter.remaining(),
            );
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) };
            if ready < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e.into());
            }
            if fds[3].revents != 0 {
                // The caller cancelled a --wait job. Dropping Process hangs up
                // precisely this PTY and its process group.
                return Ok(None);
            }
            if fds[2].revents != 0
                && let Some(endpoint) = &mut self.control
            {
                endpoint.ready(&self.events);
            }
            if ready == 0 && decoder.lone_escape() {
                decoder.flush(|event| {
                    filter.event(event, &mut pending);
                    Ok(())
                })?;
            }
            if fds[1].revents != 0 {
                let _ = self.wake.read(&mut buf);
                self.running()?;
                while let Ok(action) = self.actions.try_recv() {
                    match action {
                        Action::Input(v) => filter.input(v, &mut pending),
                        Action::Choose(id, path) => filter.choose(id, path, &mut pending),
                        Action::Cancel(id) => filter.cancel(id, &mut pending),
                        Action::Resize(size) => {
                            self.size = size;
                            if persistent_local {
                                frames.input(&mut pending);
                                frames.resize(&size);
                            } else {
                                resize(io_fd, &size)?;
                            }
                        }
                    }
                }
            }
            // A newly queued key can be written immediately: the master is
            // nonblocking. POLLOUT handles partial writes on subsequent turns.
            if persistent_local {
                frames.input(&mut pending);
            }
            if (!frames.is_empty() || !pending.is_empty())
                && (fds[1].revents != 0 || fds[0].revents & libc::POLLOUT != 0)
            {
                let result = if persistent_local {
                    frames.write(io_fd)
                } else {
                    io_fd.write(pending.as_slices().0)
                };
                match result {
                    Ok(0) => anyhow::bail!("终端写入已关闭"),
                    Ok(n) => {
                        if !persistent_local {
                            pending.drain(..n);
                        }
                    }
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::Interrupted
                            || e.raw_os_error() == Some(libc::EIO) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            if paused {
                if fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                    pending.clear();
                    frames = local::Frames::default();
                }
                continue;
            }
            if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                match read_ready(io_fd, &mut buf) {
                    Ok(0) => {}
                    Ok(n) => {
                        if scope == Scope::Viewport {
                            decoder.feed(&buf[..n], |event| {
                                filter.event(event, &mut pending);
                                Ok(())
                            })?;
                        } else if scope == Scope::Raw {
                            self.emit(Event::Data(buf[..n].to_vec()))?;
                        } else {
                            filter.event(Event::Data(buf[..n].to_vec()), &mut pending);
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
                // Darwin can report EOF as a readable descriptor without POLLHUP.
                fds[0].revents |= libc::POLLHUP;
                if !persistent_local {
                    thread::sleep(Duration::from_millis(3));
                }
            }
            if ready == 0 || fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                let status = if let Some(child) = &mut process {
                    child.0.try_wait()?
                } else {
                    None
                };
                if status.is_some()
                    || persistent_local && fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0
                {
                    decoder.flush(|event| {
                        filter.event(event, &mut pending);
                        Ok(())
                    })?;
                    filter.eof(&mut pending);
                    for event in filter.drain() {
                        self.emit(event)?;
                    }
                    return Ok(status);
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

/// Run a fixed, non-PTY mux request. Its stdin never reaches the login terminal.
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

fn control_input(input: &[u8]) -> io::Result<Stdio> {
    if input.is_empty() {
        return Ok(Stdio::null());
    }
    // Keep Linux's one-shot memfd for installers. On Darwin, stream the script
    // into the pipe below without relying on PIPE_BUF or a temporary file.
    #[cfg(target_os = "linux")]
    if input.len() > 4096 {
        use std::io::Seek;
        let mut fd = file(unsafe { libc::memfd_create(c"pico".as_ptr(), libc::MFD_CLOEXEC) })?;
        fd.write_all(input)?;
        fd.rewind()?;
        return Ok(fd.into());
    }
    Ok(Stdio::piped())
}

pub(super) fn communicate(
    owner: Option<&Worker>,
    mut cmd: Command,
    mut input: &[u8],
    deadline: Instant,
) -> Result<Vec<u8>> {
    if let Some(worker) = owner {
        worker.running()?;
    }
    ensure!(Instant::now() < deadline, "SSH 操作超时");
    cmd.stdin(control_input(input)?)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = Process::start(&mut cmd, false)?;
    let mut pipe = child.0.stdin.take();
    if let Some(writer) = &pipe {
        nonblocking(writer.as_raw_fd())?;
    }
    let mut out = child.0.stdout.take().context("无法读取 SSH 响应")?;
    nonblocking(out.as_raw_fd())?;
    let mut reply = Vec::new();
    loop {
        if let Some(worker) = owner {
            worker.running()?;
        }
        ensure!(Instant::now() < deadline, "SSH 操作超时");
        if let Some(writer) = &mut pipe {
            match writer.write(input) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(n) => {
                    input = &input[n..];
                    if input.is_empty() {
                        pipe = None; // EOF terminates prepare-jump and sh -s.
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        let mut buf = [0u8; 4096];
        match out.read(&mut buf) {
            Ok(0) => {
                if let Some(status) = child.0.try_wait()? {
                    ensure!(status.success() && pipe.is_none(), "远程命令未成功");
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
        if let Some(writer) = &pipe {
            // Drain replies while streaming the request. Even if the child
            // stops reading, the deadline and tab cancellation stay effective.
            let mut fds = [
                libc::pollfd {
                    fd: writer.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                },
                libc::pollfd {
                    fd: out.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, 20) } < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err.into());
                }
            }
        } else {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_wake_is_nonblocking_and_close_on_exec() {
        let (mut signal, mut wake) = wake_pair().unwrap();
        for fd in [&signal, &wake] {
            let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
            assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
            let status = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
            assert!(status >= 0 && status & libc::O_NONBLOCK != 0);
        }
        let mut buf = [0; 8];
        assert_eq!(
            wake.read(&mut buf).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        signal.write_all(&1u64.to_ne_bytes()).unwrap();
        wake.read_exact(&mut buf).unwrap();
        assert_eq!(u64::from_ne_bytes(buf), 1);
    }

    #[test]
    fn persistent_poll_only_wakes_for_events_and_deadlines() {
        assert_eq!(poll_timeout(true, false, false, false, None), -1);
        assert_eq!(poll_timeout(true, false, false, true, None), 20);
        assert_eq!(
            poll_timeout(true, false, false, false, Some(Duration::from_secs(60))),
            60_000
        );
        assert_eq!(
            poll_timeout(true, false, true, false, Some(Duration::from_micros(1))),
            1
        );
        assert_eq!(poll_timeout(false, false, false, false, None), 250);
    }

    #[test]
    fn persistent_stream_orders_paste_resize_and_final_output() {
        use std::os::{fd::OwnedFd, unix::net::UnixStream};
        let (mut server, client) = UnixStream::pair().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        client.set_nonblocking(true).unwrap();
        let mut stream = File::from(OwnedFd::from(client));
        let (tx, actions) = mpsc::channel();
        let (events, output) = async_channel::bounded(16);
        let (mut signal, wake) = wake_pair().unwrap();
        let mut worker = Worker {
            actions,
            wake,
            state: Arc::default(),
            events,
            size: size(80, 24, 800, 480),
            control: None,
            parent: None,
        };
        let paste = vec![b'p'; 1024 * 1024 + 17];
        for col in 81..=96 {
            tx.send(Action::Resize(size(col, 24, col * 10, 480)))
                .unwrap();
        }
        tx.send(Action::Input(paste.clone())).unwrap();
        tx.send(Action::Resize(size(120, 24, 1200, 480))).unwrap();
        signal.write_all(&1u64.to_ne_bytes()).unwrap();
        let thread = thread::spawn(move || {
            worker
                .pump(&mut stream, None, None, Scope::Viewport)
                .unwrap()
        });

        let mut frame = || {
            let mut header = [0; 4];
            server.read_exact(&mut header).unwrap();
            let n = u32::from_be_bytes(header) as usize;
            assert!((2..=16385).contains(&n));
            let mut bytes = vec![0; n];
            server.read_exact(&mut bytes).unwrap();
            bytes
        };
        let first = frame();
        assert_eq!(first[0], b'W');
        assert_eq!(u16::from_ne_bytes(first[3..5].try_into().unwrap()), 96);
        for part in paste.chunks(16384) {
            let data = frame();
            assert_eq!(data[0], b'D');
            assert_eq!(&data[1..], part);
        }
        let last = frame();
        assert_eq!(last[0], b'W');
        assert_eq!(u16::from_ne_bytes(last[3..5].try_into().unwrap()), 120);
        server.write_all(b"tail\x1b]").unwrap();
        drop(server);
        assert!(thread.join().unwrap().is_none());
        let mut bytes = Vec::new();
        while let Ok(Event::Data(part)) = output.try_recv() {
            bytes.extend(part);
        }
        assert_eq!(bytes, b"tail\x1b]");
    }

    #[test]
    fn master_identifies_shell_while_job_has_foreground() {
        let (mut master, slave) = open_pair(&size(80, 25, 800, 500)).unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "set -m; sh -c 'echo ready; read key'; exit 0"])
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        let mut shell = Process::start(&mut cmd, true).unwrap();
        let pid = shell.0.id() as i32;
        let mut fd = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut fd, 1, 3000) }, 1);
        let mut bytes = [0; 5];
        master.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"ready");
        assert_ne!(unsafe { libc::tcgetpgrp(master.as_raw_fd()) }, pid);
        assert_eq!(shell_pid(&master), pid);
        master.write_all(b"done\n").unwrap();
        assert!(shell.0.wait().unwrap().success());
    }

    #[test]
    fn process_cwd_matches_current_directory() {
        let cwd = process_cwd(std::process::id() as libc::pid_t).unwrap();
        assert_eq!(
            cwd.canonicalize().unwrap(),
            env::current_dir().unwrap().canonicalize().unwrap()
        );
    }

    #[test]
    fn child_can_access_controlling_terminal() {
        let (_master, slave) = open_pair(&size(80, 25, 800, 500)).unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "test -t 0 && test -t 1 && test -t 2 && : </dev/tty"])
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        let mut child = Process::start(&mut cmd, true).unwrap();
        assert!(child.0.wait().unwrap().success());
    }

    #[test]
    fn full_output_queue_does_not_block_input_or_resize() {
        let dir = tempfile::tempdir().unwrap();
        let result = dir.path().join("answer");
        let (tx, rx) = mpsc::channel();
        let (events, consumer) = async_channel::bounded(1);
        events.try_send(Event::Data(b"first".to_vec())).unwrap();
        let (signal, wake) = wake_pair().unwrap();
        let state = Arc::new(State::default());
        let pty = Pty {
            thread: None,
            events: events.downgrade(),
            actions: tx,
            signal,
            state: state.clone(),
        };
        let mut worker = Worker {
            actions: rx,
            wake,
            state,
            events,
            size: size(80, 24, 800, 480),
            control: None,
            parent: None,
        };
        let mut cmd = Command::new("/bin/sh");
        cmd.current_dir(dir.path()).args([
            "-c",
            "printf blocked; read input; echo $input > answer; stty size; printf end",
        ]);
        let mut tty = worker.start(cmd).unwrap();
        let worker = thread::spawn(move || worker.interact(&mut tty, None, Scope::Local).unwrap());
        let until = Instant::now() + Duration::from_secs(3);
        while !pty.state.output_paused.load(Ordering::Acquire) {
            assert!(Instant::now() < until, "PTY never paused");
            thread::sleep(Duration::from_millis(1));
        }
        pty.resize(110, 32, 1100, 640);
        pty.write(b"pass\n");
        // No receive until the shell has consumed the input and exited.
        while std::fs::read_to_string(&result).unwrap_or_default().trim() != "pass" {
            assert!(Instant::now() < until, "key blocked by renderer");
            thread::sleep(Duration::from_millis(1));
        }
        let mut bytes = Vec::new();
        while let Ok(e) = consumer.recv_blocking() {
            if let Event::Data(chunk) = e {
                bytes.extend(chunk);
            }
            pty.output_drained();
        }
        assert!(worker.join().unwrap().unwrap().success());
        let text = String::from_utf8(bytes).unwrap();
        assert!(
            text.starts_with("firstblocked") && text.contains("32 110") && text.ends_with("end"),
            "{text:?}"
        );
    }

    #[test]
    fn pty_batch_preserves_fragmented_bytes_and_end_of_stream() {
        struct Fragmented(usize);
        impl Read for Fragmented {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Err(io::Error::from_raw_os_error(libc::EIO));
                }
                let count = self.0.min(buf.len()).min(4095);
                buf[..count].fill(42);
                self.0 -= count;
                Ok(count)
            }
        }
        let mut stream = Fragmented(32768 + 3);
        let mut buf = [0; 32768];
        assert_eq!(read_ready(&mut stream, &mut buf).unwrap(), 32768);
        assert!(buf.iter().all(|b| *b == 42));
        assert_eq!(read_ready(&mut stream, &mut buf).unwrap(), 3);
        assert_eq!(
            read_ready(&mut stream, &mut buf)
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EIO)
        );
        let (mut writer, mut reader) = std::os::unix::net::UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        writer.write_all(b"x").unwrap();
        assert_eq!(read_ready(&mut reader, &mut buf).unwrap(), 1);
        assert_eq!(buf[0], b'x');
        assert_eq!(
            read_ready(&mut reader, &mut buf).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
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

    #[test]
    fn large_control_request_reaches_eof() {
        let data = vec![b'x'; 1_048_593];
        let mut command = Command::new("wc");
        command.arg("-c");
        let reply = execute(
            None,
            command,
            &data,
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(reply, data.len().to_string());
    }
}
