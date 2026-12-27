//! Passwords are opt-in. Only opaque references are serialized. Secret Service
//! and SSH receive password bytes on private pipes, never command lines or env.
use super::{
    Relay, SshHost,
    linux::{self, Terminal, Worker},
    session_id, ssh,
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    env, fs,
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::net::{UnixListener, UnixStream},
    },
    path::Path,
    process::Command,
    sync::{LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};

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

pub fn gateway_trusted(host: &SshHost, gateway: &SshHost) -> bool {
    host.credential
        .split_once(':')
        .is_some_and(|(_, grant)| grant == endpoint(gateway))
}

fn reference(host: &SshHost, credential: &str) -> Result<String> {
    let (id, grant) = credential.split_once(':').unwrap_or((credential, ""));
    ensure!(
        id.len() == 32
            && (grant.is_empty() || grant.len() == 64)
            && id
                .bytes()
                .chain(grant.bytes())
                .all(|b| b.is_ascii_hexdigit()),
        "密码引用无效"
    );
    // Include the trust grant itself in the lookup key. Editing a grant in
    // settings.json never grants access to a previously stored password.
    Ok(format!(
        "{:x}",
        Sha256::digest(format!("pawssh-v1:{}:{credential}", endpoint(host)))
    ))
}

fn keyring(owner: Option<&Worker>, action: &str, record: &str, input: &[u8]) -> Result<Vec<u8>> {
    let mut cmd = Command::new(option_env!("PAWSSH_KEYRING").unwrap_or("secret-tool"));
    cmd.arg(action);
    if action == "store" {
        cmd.arg("--label=PawSSH SSH password");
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
/// trusted_gateway must be None unless that specific forwarding was approved.
pub fn save_password(
    host: &SshHost,
    password: &str,
    trusted_gateway: Option<&SshHost>,
) -> Result<String> {
    ssh::validate(host, trusted_gateway, &Relay::Off)?;
    check_password(password.as_bytes())?;
    let mut id = session_id();
    if let Some(gateway) = trusted_gateway {
        id.push(':');
        id.push_str(&endpoint(gateway));
    }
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
    if value.0.last() == Some(&b'\n') {
        value.0.pop();
    }
    check_password(&value.0)?;
    Ok(value)
}

// Only "search" without --unlock is safe for a background probe. "lookup"
// may display a keyring-unlock dialog, so reserve it for interactive logins.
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
    let mut cmd = Command::new(option_env!("PAWSSH_KEYRING").unwrap_or("secret-tool"));
    cmd.env("LC_ALL", "C.UTF-8").env("LANGUAGE", "C").args([
        "search",
        "application",
        "pawssh",
        "record",
        &key,
    ]);
    let response = Password(
        linux::communicate(None, cmd, &[], deadline.min(now + Duration::from_secs(2))).ok()?,
    );
    let secret = parse_search(&response.0)?;
    RETRY
        .lock()
        .ok()?
        .insert(key, now + Duration::from_secs(300));
    Some(secret)
}

fn parse_search(bytes: &[u8]) -> Option<Password> {
    let mut fields = bytes.split(|&b| b == b'\n');
    let header = fields.next()?;
    if !header.starts_with(b"[")
        || !header.ends_with(b"]")
        || fields.next()? != b"label = PawSSH SSH password"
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
        let pid = peer(&stream)?;
        let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
        ensure!(
            status
                .lines()
                .find_map(|s| s.strip_prefix("PPid:"))
                .and_then(|s| s.trim().parse::<u32>().ok())
                == Some(ssh_pid),
            "认证助手并非由本次 SSH 启动"
        );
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
    fn records_bind_both_endpoints() {
        let mut target = SshHost {
            host: "server".into(),
            user: "dev".into(),
            ..Default::default()
        };
        let mut gateway = SshHost {
            host: "gw".into(),
            user: "user".into(),
            ..Default::default()
        };
        target.credential = format!("{}:{}", session_id(), endpoint(&gateway));
        let key = reference(&target, &target.credential).unwrap();
        assert!(gateway_trusted(&target, &gateway));
        gateway.user = "other".into();
        assert!(!gateway_trusted(&target, &gateway));
        target.user = "root".into();
        assert_ne!(key, reference(&target, &target.credential).unwrap());
        for bad in [b"".as_slice(), b"a\0b", b"x\ny", b"\r", b"\xff"] {
            assert!(check_password(bad).is_err());
        }
    }
}
