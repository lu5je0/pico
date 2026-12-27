//! Linux application launch broker. Abstract Unix addresses disappear with
//! their listener. There is no stale socket to unlink or path to follow.
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStringExt,
            fs::MetadataExt,
            net::{SocketAddr, UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    time::Duration,
};

const LIMIT: usize = 8192;
const TIMEOUT: Duration = Duration::from_millis(800);

#[derive(Debug, PartialEq)]
pub enum Request {
    Local(Option<PathBuf>),
    Connect(String),
}

impl Request {
    fn encode(&self) -> Vec<u8> {
        let (tag, bytes) = match self {
            Self::Local(cwd) => (
                b'L',
                cwd.as_deref()
                    .unwrap_or(Path::new(""))
                    .as_os_str()
                    .as_encoded_bytes(),
            ),
            Self::Connect(name) => (b'S', name.as_bytes()),
        };
        [&[tag][..], bytes].concat()
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > LIMIT || bytes.contains(&0) {
            return None;
        }
        match bytes {
            [b'L'] => Some(Self::Local(None)),
            [b'L', path @ ..] if path.starts_with(b"/") => {
                Some(Self::Local(Some(OsString::from_vec(path.to_vec()).into())))
            }
            [b'S', name @ ..] if !name.is_empty() => {
                Some(Self::Connect(std::str::from_utf8(name).ok()?.to_owned()))
            }
            _ => None,
        }
    }
}

// Include the executable inode as well as the version. Installing a new
// build, even under an unchanged version string, cannot route to an old one.
fn name(uid: u32, build: (u64, u64), scope: &[&Path]) -> String {
    let mut hash = Sha256::new();
    hash.update(concat!("pico-window-v1/", env!("CARGO_PKG_VERSION")).as_bytes());
    hash.update(uid.to_le_bytes());
    hash.update(build.0.to_le_bytes());
    hash.update(build.1.to_le_bytes());
    for part in scope {
        let bytes = part.as_os_str().as_encoded_bytes();
        hash.update(bytes.len().to_le_bytes());
        hash.update(bytes);
    }
    format!("pico-{:x}", hash.finalize())
}

fn socket_name() -> Option<String> {
    let dir = PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?);
    let meta = dir.symlink_metadata().ok()?;
    // SAFETY: geteuid has no pointer arguments.
    let uid = unsafe { libc::geteuid() };
    if !dir.is_absolute() || !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
        return None;
    }
    let (backend, display) = ["WAYLAND_DISPLAY", "DISPLAY"]
        .into_iter()
        .find_map(|key| env::var_os(key).filter(|v| !v.is_empty()).map(|v| (key, v)))?;
    let exe = fs::metadata("/proc/self/exe").ok()?;
    Some(name(
        uid,
        (exe.dev(), exe.ino()),
        &[
            &dir,
            Path::new(backend),
            Path::new(&display),
            &std::path::absolute(crate::config::directory()).ok()?,
            &std::path::absolute(crate::config::servers_path()).ok()?,
            &std::path::absolute(crate::config::state_path()).ok()?,
        ],
    ))
}

fn authenticate(socket: &UnixStream) -> io::Result<()> {
    // Abstract sockets have no filesystem ACL. Check kernel-provided
    // credentials in both directions before exchanging any path or name.
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: both buffers are valid and the kernel receives the exact size.
    let rc = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    if rc != 0
        || len as usize != size_of::<libc::ucred>()
        || cred.uid != unsafe { libc::geteuid() }
        || cred.pid <= 0
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let peer = fs::metadata(format!("/proc/{}/exe", cred.pid))?;
    let here = fs::metadata("/proc/self/exe")?;
    if (peer.dev(), peer.ino()) != (here.dev(), here.ino()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))
}

fn connect(name: &str) -> io::Result<UnixStream> {
    // A blocking AF_UNIX connect can wait indefinitely on a full backlog.
    // On Linux a nonblocking local connect succeeds immediately or fails.
    // SAFETY: sockaddr_un is a plain C address. The trailing bytes begin
    // with the zero that identifies a Linux abstract address.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as _;
    if name.len() >= addr.sun_path.len() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    for (to, from) in addr.sun_path[1..].iter_mut().zip(name.bytes()) {
        *to = from as _;
    }
    let len = std::mem::offset_of!(libc::sockaddr_un, sun_path) + 1 + name.len();
    // SAFETY: valid address length and a new uniquely owned stream fd.
    let stream = unsafe {
        let fd = libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = UnixStream::from_raw_fd(fd);
        if libc::connect(fd, (&raw const addr).cast(), len as _) != 0 {
            return Err(io::Error::last_os_error());
        }
        stream
    };
    stream.set_nonblocking(false)?;
    Ok(stream)
}

fn receive(mut socket: UnixStream, tx: &async_channel::Sender<Request>) -> io::Result<()> {
    authenticate(&socket)?;
    // The GUI may take longer than the client timeout to start. Only
    // request data once ready, so a fallback launch is never replayed later.
    socket.write_all(b"P")?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut socket)
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    let request = Request::decode(&bytes).ok_or(io::ErrorKind::InvalidData)?;
    tx.try_send(request)
        .map_err(|_| io::ErrorKind::WouldBlock)?;
    socket.write_all(b"OK")
}

pub enum Startup {
    Forwarded,
    Primary(UnixListener),
    Standalone,
}

fn route(name: &str, request: &Request) -> io::Result<Startup> {
    let addr = SocketAddr::from_abstract_name(name)?;
    match UnixListener::bind_addr(&addr) {
        Ok(listener) => return Ok(Startup::Primary(listener)),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {}
        Err(e) => return Err(e),
    }
    let bytes = request.encode();
    if bytes.len() > LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut stream = connect(name)?;
    authenticate(&stream)?;
    let mut ready = [0];
    stream.read_exact(&mut ready)?;
    if &ready != b"P" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream.write_all(&bytes)?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut ack = [0; 2];
    stream.read_exact(&mut ack)?;
    if &ack != b"OK" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Startup::Forwarded)
}

pub fn start(request: Request) -> Startup {
    socket_name()
        .and_then(|name| route(&name, &request).ok())
        .unwrap_or(Startup::Standalone)
}

pub fn listen(listener: UnixListener) -> io::Result<async_channel::Receiver<Request>> {
    let (tx, rx) = async_channel::bounded(16);
    std::thread::Builder::new()
        .name("pico-launch".into())
        .spawn(move || {
            for connection in listener.incoming() {
                match connection {
                    Ok(stream) => {
                        let _ = receive(stream, &tx);
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
                if tx.is_closed() {
                    break;
                }
            }
        })?;
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_paths_and_named_connections() {
        let path = PathBuf::from(OsString::from_vec(b"/cwd/\xff".to_vec()));
        for request in [
            Request::Local(Some(path)),
            Request::Local(None),
            Request::Connect("工作站".into()),
        ] {
            assert_eq!(Request::decode(&request.encode()), Some(request));
        }
        for bad in [b"Lrelative".as_slice(), b"L/\0", b"S", b"S\xff", b"run"] {
            assert!(Request::decode(bad).is_none());
        }
        assert!(Request::decode(&vec![b'S'; LIMIT + 1]).is_none());
    }

    #[test]
    fn display_config_and_build_scopes_do_not_collide() {
        let scope = |build, display: &str, config: &str| {
            name(123, build, &[Path::new(display), Path::new(config)])
        };
        let reference = scope((1, 2), "wayland-1", "/a");
        assert_ne!(reference, scope((1, 3), "wayland-1", "/a"));
        assert_ne!(reference, scope((1, 2), "wayland-2", "/a"));
        assert_ne!(reference, scope((1, 2), "wayland-1", "/b"));
    }

    #[test]
    fn forwarded_request_is_acknowledged_and_listener_can_rebind() {
        let name = format!("pico-ipc-test-{}", std::process::id());
        let request = Request::Connect("sample".into());
        let Startup::Primary(listener) = route(&name, &request).unwrap() else {
            panic!()
        };
        let (tx, rx) = async_channel::bounded(1);
        let worker =
            std::thread::spawn(move || receive(listener.accept().unwrap().0, &tx).unwrap());
        assert!(matches!(
            route(&name, &request).unwrap(),
            Startup::Forwarded
        ));
        worker.join().unwrap();
        assert_eq!(rx.recv_blocking().unwrap(), request);
        assert!(matches!(
            route(&name, &request).unwrap(),
            Startup::Primary(_)
        ));
    }
}
