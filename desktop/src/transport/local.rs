//! Local PTYs use the same C session engine as SSH without an SSH loopback.
//! Only input is framed. Output is an ordinary terminal stream with the
//! server's in-band viewport notices, as on persistent SSH connections.
mod cli;
pub use cli::local_cli;

use super::RemoteSession;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::VecDeque,
    env,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const BLOCK: usize = 16_384;
const TIMEOUT: Duration = Duration::from_secs(3);
const SOCKET: &str = "server.sock";

unsafe extern "C" {
    fn pico_local_serve(path: *const libc::c_char, control: *const libc::c_char) -> libc::c_int;
}

pub(super) fn runtime() -> Result<PathBuf> {
    let uid = unsafe { libc::geteuid() };
    let primary = env::var_os("XDG_RUNTIME_DIR").filter(|s| !s.is_empty());
    let mut dir = match primary {
        Some(base) => {
            let base = PathBuf::from(base);
            let meta = base.symlink_metadata()?;
            ensure!(
                base.is_absolute()
                    && meta.is_dir()
                    && meta.uid() == uid
                    && meta.mode() & 0o077 == 0,
                "本机运行目录不安全"
            );
            base.join("pico-local")
        }
        None => env::temp_dir().join(format!("pico-local-{uid}")),
    };
    ensure!(dir.is_absolute(), "本机运行目录须为绝对路径");
    // Darwin's sun_path has only 104 bytes. Preserve the runtime namespace
    // even for long sandbox and test paths.
    if dir.join(SOCKET).as_os_str().as_bytes().len() >= 104 {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(dir.as_os_str().as_bytes());
        dir = Path::new("/tmp").join(format!("pico-{uid}-{hash:x}"));
    }
    Ok(dir)
}

pub(super) fn private(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o777 == 0o700,
        "本机持久化目录权限不安全"
    );
    Ok(())
}

fn serve() -> Result<()> {
    let dir = runtime()?;
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    private(&dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join("server.lock"))?;
    // The socket path is stable across GUI restarts and binary upgrades.
    // Only the lock holder can repair a stale socket. The shell never inherits it.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let e = io::Error::last_os_error();
        if e.kind() == io::ErrorKind::WouldBlock {
            return Ok(());
        }
        return Err(e.into());
    }
    let path = CString::new(dir.join(SOCKET).as_os_str().as_bytes())?;
    let control = CString::new(super::control::directory().as_os_str().as_bytes())?;
    // SAFETY: the C event loop runs in a fresh process before GPUI or workers start.
    let rc = unsafe { pico_local_serve(path.as_ptr(), control.as_ptr()) };
    ensure!(rc == 0, "本机持久化服务异常退出");
    Ok(())
}

pub(super) fn verified(socket: &UnixStream) -> bool {
    let fd = socket.as_raw_fd();
    #[cfg(target_os = "linux")]
    unsafe {
        let mut peer: libc::ucred = std::mem::zeroed();
        let mut n = size_of::<libc::ucred>() as libc::socklen_t;
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &mut n,
        ) == 0
            && n as usize == size_of::<libc::ucred>()
            && peer.uid == libc::geteuid()
            && peer.pid > 0
    }
    #[cfg(target_os = "macos")]
    unsafe {
        let (mut uid, mut gid) = (0, 0);
        libc::getpeereid(fd, &mut uid, &mut gid) == 0 && uid == libc::geteuid()
    }
}

fn existing() -> Result<Option<UnixStream>> {
    let dir = runtime()?;
    let path = dir.join(SOCKET);
    if !fs::exists(&dir)? {
        return Ok(None);
    }
    private(&dir)?;
    let meta = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        meta.file_type().is_socket()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0,
        "本机持久化套接字权限不安全"
    );
    let connection = match UnixStream::connect(path) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    ensure!(verified(&connection), "本机服务身份不符");
    connection.set_read_timeout(Some(TIMEOUT))?;
    connection.set_write_timeout(Some(TIMEOUT))?;
    Ok(Some(connection))
}

fn start() -> Result<UnixStream> {
    static STARTING: Mutex<()> = Mutex::new(());
    let _guard = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = existing()? {
        return Ok(s);
    }
    let mut cmd = Command::new(env::current_exe()?);
    super::control::local_env(&mut cmd)?;
    cmd.args(["--local-server", "serve"])
        .env("SHELL", super::linux::login_shell())
        .env("TERM", super::linux::local_term())
        .env("TERM_PROGRAM", "pico")
        .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"))
        .env_remove("LINES")
        .env_remove("COLUMNS")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "macos")]
    if env::var_os("LANG").is_none() {
        cmd.env("LANG", "en_US.UTF-8");
    }
    // A GUI window, app instance or CLI session may go away independently.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("无法启动本机持久化服务")?;
    thread::Builder::new()
        .name("pico-local-reap".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    let deadline = Instant::now() + TIMEOUT;
    // A warm executable can publish the socket in less than one frame.
    // Back off only on a slow start, and never poll during normal use.
    let mut delay_ms = 1;
    loop {
        if let Some(s) = existing()? {
            return Ok(s);
        }
        ensure!(Instant::now() < deadline, "启动本机持久化服务超时");
        thread::sleep(Duration::from_millis(delay_ms));
        delay_ms = (delay_ms * 2).min(10);
    }
}

fn send(socket: &mut UnixStream, bytes: &[u8]) -> Result<()> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= BLOCK + 1,
        "本机请求过长"
    );
    socket.write_all(&(bytes.len() as u32).to_be_bytes())?;
    socket.write_all(bytes)?;
    Ok(())
}

fn accepted(status: u8) -> Result<()> {
    match status {
        b'K' => Ok(()),
        b'N' => bail!("本机会话已结束或不存在"),
        b'M' => bail!("会话 ID 前缀不唯一"),
        b'L' => bail!("本机会话或连接数已达上限"),
        b'B' => bail!("会话正在关闭"),
        _ => bail!("本机服务拒绝了请求"),
    }
}

fn control(payload: &[u8]) -> Result<Option<String>> {
    let Some(mut socket) = existing()? else {
        return Ok(None);
    };
    send(&mut socket, payload)?;
    let mut reply = Vec::new();
    socket.take(65_538).read_to_end(&mut reply)?;
    ensure!(
        !reply.is_empty() && reply.len() <= 65_537,
        "本机服务响应无效"
    );
    accepted(reply[0])?;
    Ok(Some(String::from_utf8(reply.split_off(1))?))
}

pub fn discover_local() -> Result<Vec<RemoteSession>> {
    let Some(body) = control(b"Q\x01")? else {
        return Ok(Vec::new());
    };
    let mut rows = pico_core::sessions::parse(&body)?;
    super::layouts::read_local(&mut rows)?;
    ensure!(rows.iter().all(|r| r.port == 0), "本机会话类型错误");
    Ok(rows)
}
pub fn stop_local(id: &str) -> Result<()> {
    ensure!(pico_core::sessions::valid_id(id), "会话 ID 无效");
    control(format!("T{id}").as_bytes())?.context("本机服务未启动")?;
    Ok(())
}

fn encode(size: &libc::winsize) -> [u8; 8] {
    let mut bytes = [0u8; 8];
    for (dst, value) in
        bytes
            .chunks_exact_mut(2)
            .zip([size.ws_row, size.ws_col, size.ws_xpixel, size.ws_ypixel])
    {
        dst.copy_from_slice(&value.to_ne_bytes());
    }
    bytes
}

pub(super) fn queue_input(out: &mut VecDeque<u8>, pending: &mut VecDeque<u8>) {
    while !pending.is_empty() {
        let n = pending.len().min(BLOCK);
        out.extend(((n + 1) as u32).to_be_bytes());
        out.push_back(b'D');
        out.extend(pending.drain(..n));
    }
}
pub(super) fn queue_resize(out: &mut VecDeque<u8>, size: &libc::winsize) {
    out.extend(9u32.to_be_bytes());
    out.push_back(b'W');
    out.extend(encode(size));
}

pub(super) struct Attachment {
    pub socket: UnixStream,
    pub tty: Option<File>,
}

pub(super) fn attach(
    id: &str,
    resume: bool,
    cwd: Option<&Path>,
    size: &libc::winsize,
    viewport: bool,
) -> Result<Attachment> {
    ensure!(pico_core::sessions::valid_id(id), "会话 ID 无效");
    let mut request = vec![if resume { b'R' } else { b'A' }];
    request.extend_from_slice(id.as_bytes());
    request.extend(encode(size));
    request.push(u8::from(viewport));
    let mut socket = if resume {
        existing()?.context("本地服务未运行，无法恢复会话")?
    } else {
        let home = env::var_os("HOME").map(PathBuf::from);
        let dir = cwd.or(home.as_deref()).unwrap_or(Path::new("/"));
        ensure!(dir.is_absolute() && dir.is_dir(), "本地工作目录无效");
        request.extend_from_slice(dir.as_os_str().as_bytes());
        start()?
    };
    send(&mut socket, &request)?;
    let tty = ack(&mut socket)?;
    socket.set_read_timeout(None)?;
    socket.set_write_timeout(None)?;
    Ok(Attachment { socket, tty })
}

fn ack(socket: &mut UnixStream) -> Result<Option<File>> {
    // A terminal-browser file probe still has to prove ownership against
    // the actual PTY. The duplicate is never used to read or inject data.
    use std::os::fd::FromRawFd;
    let mut status = 0u8;
    let mut iov = libc::iovec {
        iov_base: (&raw mut status).cast(),
        iov_len: 1,
    };
    let mut ancillary = [0usize; 4];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = ancillary.as_mut_ptr().cast();
    msg.msg_controllen = size_of_val(&ancillary) as _;
    #[cfg(target_os = "linux")]
    let flags = libc::MSG_CMSG_CLOEXEC;
    #[cfg(target_os = "macos")]
    let flags = 0;
    let n = unsafe { libc::recvmsg(socket.as_raw_fd(), &mut msg, flags) };
    if n < 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(n == 1, "未收到本机会话确认");
    let mut tty = None;
    // SAFETY: the kernel populated an aligned buffer. Own and close every
    // delivered descriptor, including any extras in a malformed response.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let count = ((*c).cmsg_len as usize).saturating_sub(libc::CMSG_LEN(0) as usize)
                    / size_of::<i32>();
                for i in 0..count {
                    let fd = libc::CMSG_DATA(c).cast::<i32>().add(i).read_unaligned();
                    let file = File::from_raw_fd(fd);
                    if tty.is_none() {
                        tty = Some(file);
                    }
                }
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    accepted(status)?;
    ensure!(msg.msg_flags & libc::MSG_CTRUNC == 0, "本机 PTY 信息被截断");
    #[cfg(target_os = "linux")]
    ensure!(tty.is_some(), "未收到本机 PTY");
    // Darwin has no MSG_CMSG_CLOEXEC. Older Mac daemons do not send a PTY
    // descriptor and cannot grant access to local browser frames.
    #[cfg(target_os = "macos")]
    if let Some(file) = &tty {
        // SAFETY: the received descriptor is owned by file.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(tty)
}
