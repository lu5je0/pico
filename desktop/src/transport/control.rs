//! One local Unix socket per attached terminal. Its route is the source pane,
//! not whichever window happens to be in front when a client submits a job.
mod cli;
use super::{Event, local};
use anyhow::{Context, Result, bail, ensure};
pub(super) use cli::register_ssh;
pub use cli::{HELP, run};
use serde_json::Value;
use std::{
    env, fs,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) const ENV: &str = "PICO_LISTEN_ON";

// A local PTY can be launched by an outer Kitty or SSH process. Its client
// must never target that outer terminal instead of its own pane.
pub(super) fn local_env(cmd: &mut Command) -> Result<()> {
    cmd.env("PICO_BIN", env::current_exe()?).env_remove(ENV);
    for key in [
        "SSH_TTY",
        "SSH_CLIENT",
        "SSH_CONNECTION",
        "KITTY_LISTEN_ON",
        "KITTY_PID",
        "KITTY_WINDOW_ID",
        "KITTY_PUBLIC_KEY",
        "TERMINAL_BROWSER_TERMINAL_SOCKET",
    ] {
        cmd.env_remove(key);
    }
    Ok(())
}
const LIMIT: usize = 32768;
const TIMEOUT: Duration = Duration::from_secs(4);

// Keep even the longest Darwin sockaddr_un below 104 bytes. The directory
// is private to this uid, and the session token survives a desktop restart.
pub(super) fn directory() -> PathBuf {
    PathBuf::from(format!("/tmp/pico-control-{}", unsafe { libc::geteuid() }))
}

#[derive(Debug, Clone)]
pub struct Response(Arc<UnixStream>);
impl PartialEq for Response {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for Response {}
impl Response {
    pub(super) fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
    pub(crate) fn disconnected(&self) -> bool {
        let mut fd = libc::pollfd {
            fd: self.fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // A client sends a single request, then only reads until completion.
        // SAFETY: the borrowed stream owns this descriptor for the whole poll.
        unsafe { libc::poll(&mut fd, 1, 0) > 0 }
    }
    pub fn reply(&self, obj: &Value) {
        let mut msg = obj.to_string();
        msg.push('\n');
        // No blocking writes from the UI or PTY worker.
        let _ = self.0.as_ref().write_all(msg.as_bytes());
    }
    pub fn error(&self, msg: &str) {
        self.reply(&serde_json::json!({"error":msg}))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub argv: Vec<String>,
    pub response: Response,
    pub wait: bool,
}
impl Launch {
    pub(super) fn command(&self) -> Command {
        let mut cmd = Command::new(&self.argv[0]);
        cmd.args(&self.argv[1..]);
        cmd
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub action: Action,
    pub response: Response,
}
#[derive(Debug, Clone)]
pub enum Action {
    SshSession(super::ssh_cli::Mux),
    List,
    Focus(u64),
    Close(u64),
    Open(Open),
}
#[derive(Debug, Clone)]
pub struct Open {
    pub inherit_ssh: bool,
    pub cwd: PathBuf,
    pub split: Option<Split>,
    pub keep_focus: bool,
    pub wait: bool,
    pub argv: Vec<String>,
}
#[derive(Debug, Clone, Copy)]
pub struct Split {
    pub vertical: bool,
    pub before: bool,
    pub size: f32,
}

pub(super) struct Endpoint {
    pub path: PathBuf,
    inode: u64,
    listener: UnixListener,
    pending: Option<(UnixStream, Instant, Vec<u8>)>,
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        if self
            .path
            .symlink_metadata()
            .is_ok_and(|m| m.ino() == self.inode && m.file_type().is_socket())
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}
impl Endpoint {
    pub fn bind(id: String) -> Result<Self> {
        ensure!(pico_core::sessions::valid_id(&id), "无效的窗格标识");
        let dir = directory();
        if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&dir)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        local::private(&dir)?;
        let path = dir.join(id);
        // Never replace a live listener, a symlink or an unrelated file.
        if let Ok(m) = path.symlink_metadata() {
            ensure!(
                m.file_type().is_socket() && m.uid() == unsafe { libc::geteuid() },
                "控制路径已被占用"
            );
            ensure!(
                matches!(UnixStream::connect(&path), Err(e) if e.kind() == io::ErrorKind::ConnectionRefused),
                "已由其他窗格控制"
            );
            ensure!(path.symlink_metadata()?.ino() == m.ino(), "控制路径已改变");
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        let inode = path.symlink_metadata()?.ino();
        let endpoint = Self {
            path,
            inode,
            listener,
            pending: None,
        };
        fs::set_permissions(&endpoint.path, fs::Permissions::from_mode(0o600))?;
        endpoint.listener.set_nonblocking(true)?;
        Ok(endpoint)
    }
    // Use the worker's existing poll loop. A slow or incomplete CLI request
    // never blocks keyboard input, resize events or the output stream.
    pub fn fd(&mut self) -> RawFd {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, at, _)| at.elapsed() >= TIMEOUT)
        {
            self.pending = None
        }
        self.pending
            .as_ref()
            .map_or_else(|| self.listener.as_raw_fd(), |(s, _, _)| s.as_raw_fd())
    }
    pub fn ready(&mut self, events: &async_channel::Sender<Event>) {
        let Some((mut stream, at, mut bytes)) = self.pending.take() else {
            if let Ok((stream, _)) = self.listener.accept()
                && local::verified(&stream)
                && stream.set_nonblocking(true).is_ok()
            {
                self.pending = Some((stream, Instant::now(), Vec::new()));
            }
            return;
        };
        let mut chunk = [0u8; 4096];
        let n = match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                0
            }
            Err(_) => return,
        };
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() <= LIMIT && !bytes.contains(&b'\n') {
            self.pending = Some((stream, at, bytes));
            return;
        }
        let response = Response(Arc::new(stream));
        match cli::decode(&bytes) {
            Ok(action) => {
                if events
                    .try_send(Event::Control(Request {
                        action,
                        response: response.clone(),
                    }))
                    .is_err()
                {
                    response.error("终端正忙或已关闭")
                }
            }
            Err(e) => response.error(&e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_checks_identity_and_delivers_one_fragmented_request() {
        let id = super::super::session_id();
        let mut listener = Endpoint::bind(id).unwrap();
        let path = listener.path.clone();
        let mut client = UnixStream::connect(&path).unwrap();
        assert!(local::verified(&client));
        assert_eq!(path.symlink_metadata().unwrap().mode() & 0o777, 0o600);
        let (tx, rx) = async_channel::bounded(1);
        listener.ready(&tx);
        client
            .write_all(br#"{"version":1,"cwd":"/tmp","args":"#)
            .unwrap();
        listener.ready(&tx);
        assert!(rx.is_empty());
        client.write_all(b"[\"ls\"]}\n").unwrap();
        listener.ready(&tx);
        let Event::Control(request) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert!(matches!(request.action, Action::List));
        assert!(!request.response.disconnected());
        request.response.reply(&serde_json::json!([]));
        let mut out = [0; 3];
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        client.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"[]\n");
        drop(client);
        assert!(request.response.disconnected());
        drop(listener);
        assert!(!path.exists());
    }
}
