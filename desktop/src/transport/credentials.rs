//! Passwords are opt-in. Only opaque references are serialized. Use the system
//! credential store and a private askpass socket, never command lines or env.
#[cfg(target_os = "linux")]
use super::linux;
use super::{
    Relay, SshHost,
    linux::{Terminal, Worker},
    session_id, ssh,
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    env,
    io::{self, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    process::Command,
    sync::{LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};
#[cfg(target_os = "linux")]
use std::{fs, os::fd::AsRawFd};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod vault;
#[cfg(target_os = "macos")]
use macos::{keyring, peer, unlocked, verify_parent};

const ASKPASS_SOCKET: &str = "PAWSSH_ASKPASS_SOCKET_V1";

/// Bound to the saved profile coordinates. Editing an address or username
/// cannot silently reuse a password that was saved for a different endpoint.
fn endpoint(host: &SshHost) -> String {
    let mut hash = Sha256::new();
    for field in [&host.user, &host.host, &host.identity] {
        hash.update(field.as_bytes());
        hash.update([0]);
    }
    hash.update(host.port.to_be_bytes());
    format!("{:x}", hash.finalize())
}

fn reference(host: &SshHost, credential: &str) -> Result<String> {
    // Old references may contain a trailing gateway hash. Keep every byte of
    // the original reference as part of the keyring key.
    let (id, suffix) = credential.split_once(':').unwrap_or((credential, ""));
    ensure!(
        id.len() == 32
            && (credential.len() == 32 || suffix.len() == 64)
            && id
                .bytes()
                .chain(suffix.bytes())
                .all(|b| b.is_ascii_hexdigit()),
        "密码引用无效"
    );
    Ok(format!(
        "{:x}",
        Sha256::digest(format!("pawssh-v1:{}:{credential}", endpoint(host)))
    ))
}

#[cfg(target_os = "linux")]
fn keyring(owner: Option<&Worker>, action: &str, record: &str, input: &[u8]) -> Result<Vec<u8>> {
    let mut cmd = Command::new(option_env!("PAWSSH_KEYRING").unwrap_or("secret-tool"));
    cmd.arg(action);
    if action == "store" {
        cmd.arg("--label=pico SSH password");
    }
    cmd.args(["application", "pawssh", "record", record]);
    linux::communicate(owner, cmd, input, Instant::now() + Duration::from_secs(15)).map_err(|_| {
        anyhow::anyhow!("系统密钥环不可用或凭据失效，请检查 Secret Service 和 secret-tool")
    })
}

fn check_password(bytes: &[u8]) -> Result<()> {
    ensure!(
        (1..=4096).contains(&bytes.len())
            && std::str::from_utf8(bytes).is_ok()
            && !bytes.iter().any(|b| matches!(b, 0 | b'\r' | b'\n')),
        "密码必须是 1–4096 字节的单行 UTF-8 文本"
    );
    Ok(())
}

/// Only call after the user entered a password and explicitly chose to save it.
pub fn save_password(host: &SshHost, password: &str) -> Result<String> {
    ssh::validate(host, None, &Relay::Off)?;
    check_password(password.as_bytes())?;
    let id = session_id();
    keyring(None, "store", &reference(host, &id)?, password.as_bytes())?;
    Ok(id)
}

pub fn clear_password(host: &SshHost) -> Result<()> {
    if !host.credential.is_empty() {
        keyring(None, "clear", &reference(host, &host.credential)?, &[])?;
    }
    Ok(())
}

pub(super) struct Password(pub(super) Vec<u8>);
impl Drop for Password {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe {
                std::ptr::write_volatile(byte, 0);
            }
        }
    }
}

pub(super) fn lookup(worker: &Worker, host: &SshHost) -> Result<Password> {
    let mut value = Password(keyring(
        Some(worker),
        "lookup",
        &reference(host, &host.credential)?,
        &[],
    )?);
    // A local authorization sheet can outlive the tab which requested it.
    worker.running()?;
    if value.0.last() == Some(&b'\n') {
        value.0.pop();
    }
    check_password(&value.0)?;
    Ok(value)
}

// Background probes never ask the user to unlock a keychain.
// A rejected password must not be retried on every automatic refresh.
static RETRY: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Mutex::default);

pub(super) fn silent(host: &SshHost, deadline: Instant) -> Option<Password> {
    let key = reference(host, &host.credential).ok()?;
    let now = Instant::now();
    {
        let mut retry = RETRY.lock().ok()?;
        retry.retain(|_, until| *until > now);
        if retry.contains_key(&key) {
            return None;
        }
        retry.insert(key.clone(), now + Duration::from_secs(30));
    }
    #[cfg(target_os = "macos")]
    let secret = unlocked(&key, deadline)?;
    #[cfg(target_os = "linux")]
    let secret = unlocked(None, &key, deadline)?;
    RETRY
        .lock()
        .ok()?
        .insert(key, now + Duration::from_secs(300));
    Some(secret)
}

// A new jump login is a foreground request. On macOS, allow Keychain UI
// and keep the authorized result even when unlocking takes several seconds.
#[cfg(target_os = "macos")]
pub(super) use lookup as jump_password;

#[cfg(target_os = "linux")]
pub(super) fn jump_password(worker: &Worker, host: &SshHost) -> Result<Password> {
    let key = reference(host, &host.credential)?;
    unlocked(Some(worker), &key, Instant::now() + Duration::from_secs(2)).context("目标密码不可用")
}

#[cfg(target_os = "linux")]
fn unlocked(owner: Option<&Worker>, key: &str, deadline: Instant) -> Option<Password> {
    let mut cmd = Command::new(option_env!("PAWSSH_KEYRING").unwrap_or("secret-tool"));
    cmd.env("LC_ALL", "C.UTF-8").env("LANGUAGE", "C").args([
        "search",
        "application",
        "pawssh",
        "record",
        key,
    ]);
    let deadline = deadline.min(Instant::now() + Duration::from_secs(2));
    let response = Password(linux::communicate(owner, cmd, &[], deadline).ok()?);
    parse_search(&response.0)
}

#[cfg(target_os = "linux")]
fn parse_search(bytes: &[u8]) -> Option<Password> {
    let mut fields = bytes.split(|&b| b == b'\n');
    let header = fields.next()?;
    if !header.starts_with(b"[")
        || !header.ends_with(b"]")
        || !matches!(
            fields.next()?,
            b"label = pico SSH password" | b"label = PawSSH SSH password"
        )
    {
        return None;
    }
    let secret = fields.next()?.strip_prefix(b"secret = ")?;
    check_password(secret).ok()?;
    Some(Password(secret.to_vec()))
}

pub(super) fn authenticated(host: &SshHost) {
    if let (Ok(key), Ok(mut retry)) = (reference(host, &host.credential), RETRY.lock()) {
        retry.remove(&key);
    }
}

#[cfg(target_os = "linux")]
fn peer(socket: &UnixStream) -> Result<u32> {
    let mut creds = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SO_PEERCRED is assigned by the kernel when the local socket connects.
    let credentials = unsafe {
        ensure!(
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                creds.as_mut_ptr().cast(),
                &mut len
            ) == 0,
            "无法确认认证通道"
        );
        creds.assume_init()
    };
    ensure!(
        credentials.pid > 0
            && credentials.uid == unsafe { libc::geteuid() }
            && fs::read_link(format!("/proc/{}/exe", credentials.pid))? == env::current_exe()?,
        "认证助手身份不符"
    );
    Ok(credentials.pid as u32)
}

#[cfg(target_os = "linux")]
fn verify_parent(pid: u32, ssh_pid: u32) -> Result<()> {
    let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
    ensure!(
        status
            .lines()
            .find_map(|s| s.strip_prefix("PPid:"))
            .and_then(|s| s.trim().parse::<u32>().ok())
            == Some(ssh_pid),
        "认证助手并非由本次 SSH 启动"
    );
    Ok(())
}

/// Called by main() before GPUI initialization. This helper never interprets
/// terminal output. OpenSSH asks it once, only for password authentication.
pub fn askpass() -> bool {
    let Some(path) = env::var_os(ASKPASS_SOCKET) else {
        return false;
    };
    if answer(Path::new(&path)).is_err() {
        std::process::exit(1);
    }
    true
}

fn answer(path: &Path) -> Result<()> {
    let prompt = env::args().nth(1).context("缺少认证提示")?;
    ensure!(
        prompt.trim_end().ends_with("'s password:")
            && !prompt.contains(['\r', '\n'])
            && env::var_os("SSH_ASKPASS_PROMPT").is_none(),
        "拒绝非密码提示"
    );
    let stream = UnixStream::connect(path)?;
    peer(&stream)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut value = Password(Vec::with_capacity(4097));
    stream.take(4097).read_to_end(&mut value.0)?;
    check_password(&value.0)?;
    let mut output = io::stdout().lock();
    output.write_all(&value.0)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

pub(super) struct Askpass {
    socket: UnixListener,
    once: Option<Password>,
}
impl Askpass {
    pub(super) fn bind(command: &mut Command, auth: &Path, password: Password) -> Result<Self> {
        let socket = UnixListener::bind(auth)?;
        socket.set_nonblocking(true)?;
        command
            .env("SSH_ASKPASS", env::current_exe()?)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(ASKPASS_SOCKET, auth)
            .env_remove("SSH_ASKPASS_PROMPT")
            .env("LC_ALL", "C");
        Ok(Self {
            socket,
            once: Some(password),
        })
    }
    pub(super) fn poll(&mut self, ssh_pid: u32) -> Result<()> {
        let mut stream = match self.socket.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        verify_parent(peer(&stream)?, ssh_pid)?;
        // Nested ProxyJump clients cannot request the outer password.
        let secret = self.once.take().context("重复的密码请求")?;
        stream.set_write_timeout(Some(Duration::from_millis(250)))?;
        stream.write_all(&secret.0)?;
        Ok(())
    }
}

pub(super) fn authenticate(
    worker: &Worker,
    mut command: Command,
    control: &Path,
    auth: &Path,
    password: Password,
) -> Result<Terminal> {
    let mut helper = Askpass::bind(&mut command, auth, password)?;
    let mut tty = worker.start(command)?;
    let until = Instant::now() + Duration::from_secs(25);
    while !control.exists() {
        worker.running()?;
        ensure!(Instant::now() < until, "密码登录超时");
        helper.poll(tty.process_id()?)?;
        thread::sleep(Duration::from_millis(20));
    }
    Ok(tty)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn silent_keyring_read_only_uses_unlocked_values() {
        let unlocked = "[/1]\nlabel = PawSSH SSH password\nsecret =   空 格  \ncreated = date\n";
        assert_eq!(
            parse_search(unlocked.as_bytes()).unwrap().0,
            "  空 格  ".as_bytes()
        );
        assert!(parse_search(b"[/1]\nlabel = PawSSH SSH password\ncreated = date\n").is_none());
        assert!(parse_search(b"").is_none());
    }
    #[test]
    fn ordinary_and_legacy_references_still_bind_the_target() {
        let mut target = SshHost {
            host: "server".into(),
            user: "dev".into(),
            ..Default::default()
        };
        target.credential = "a".repeat(32);
        assert_eq!(
            reference(&target, &target.credential).unwrap(),
            "44110a0618f5ee7cf86852acc4f263af96e4f3acfdfaf0e8d214c9fda5f9df36"
        );
        target.credential.push(':');
        target.credential.push_str(&"b".repeat(64));
        let key = reference(&target, &target.credential).unwrap();
        assert_eq!(
            key,
            "e34f314a9b7f7dadccbfd33d2945c00cbc061fa69268972a1cffc7722ce8ae7a"
        );
        target.user = "root".into();
        assert_ne!(key, reference(&target, &target.credential).unwrap());
        for bad in [b"".as_slice(), b"a\0b", b"x\ny", b"\r", b"\xff"] {
            assert!(check_password(bad).is_err());
        }
    }
}
