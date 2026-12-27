//! Darwin's Unix socket peer credentials and local Keychain backend.
use super::{Password, Worker};
use anyhow::{Result, bail, ensure};
use std::{
    mem::size_of,
    os::{fd::AsRawFd, unix::net::UnixStream},
    time::Instant,
};

mod keychain;

pub(super) fn keyring(
    owner: Option<&Worker>,
    action: &str,
    record: &str,
    input: &[u8],
) -> Result<Vec<u8>> {
    if let Some(worker) = owner {
        worker.running()?;
    }
    match action {
        "store" => keychain::store(record, input)?,
        "clear" => keychain::clear(record)?,
        "lookup" => return keychain::read(record, false),
        _ => bail!("无效的钥匙串操作"),
    }
    Ok(Vec::new())
}

pub(super) fn unlocked(owner: Option<&Worker>, key: &str, deadline: Instant) -> Option<Password> {
    if Instant::now() >= deadline {
        return None;
    }
    if let Some(worker) = owner {
        worker.running().ok()?;
    }
    let value = Password(keychain::read(key, true).ok()?);
    if let Some(worker) = owner {
        worker.running().ok()?;
    }
    (Instant::now() < deadline).then_some(value)
}

fn executable(pid: libc::pid_t) -> Result<[u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize]> {
    let mut path = [0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // Ask the kernel for both paths, so e.g. /tmp and /private/tmp aliases
    // resolve identically. Never trust the peer's argv[0] or process name.
    let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    ensure!(n > 0 && (n as usize) < path.len(), "无法核对认证助手路径");
    Ok(path)
}

pub(super) fn peer(socket: &UnixStream) -> Result<u32> {
    let fd = socket.as_raw_fd();
    let (mut uid, mut gid) = (0, 0);
    let mut pid: libc::pid_t = 0;
    let mut len = size_of::<libc::pid_t>() as libc::socklen_t;
    // Both calls read kernel-supplied identities on the same connected fd.
    let verified = unsafe {
        libc::getpeereid(fd, &mut uid, &mut gid) == 0
            && uid == libc::geteuid()
            && libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &mut len,
            ) == 0
    };
    ensure!(
        verified && len as usize == size_of::<libc::pid_t>() && pid > 0,
        "无法确认认证通道"
    );
    ensure!(
        executable(pid)? == executable(std::process::id() as libc::pid_t)?,
        "认证助手身份不符"
    );
    Ok(pid as u32)
}

pub(super) fn verify_parent(pid: u32, ssh_pid: u32) -> Result<()> {
    // Only the direct child of the exact OpenSSH process we started may
    // consume this password, never a nested ProxyJump or another pico.
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let len = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(
            pid as libc::pid_t,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            len,
        )
    };
    ensure!(n == len, "无法核对认证助手进程");
    let info = unsafe { info.assume_init() };
    ensure!(
        info.pbi_pid == pid
            && info.pbi_uid == unsafe { libc::geteuid() }
            && info.pbi_ppid == ssh_pid
            && ssh_pid != 0,
        "认证助手并非由本次 SSH 启动"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn check_both_socket_ends_and_reject_wrong_parent() {
        let dir = tempfile::Builder::new()
            .prefix("pico-ipc")
            .tempdir_in("/tmp")
            .unwrap();
        let path = dir.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        let child = UnixStream::connect(path).unwrap();
        let (server, _) = listener.accept().unwrap();
        let pid = std::process::id();
        assert_eq!(peer(&child).unwrap(), pid);
        assert_eq!(peer(&server).unwrap(), pid);
        verify_parent(pid, unsafe { libc::getppid() as u32 }).unwrap();
        assert!(verify_parent(pid, pid).is_err());
    }

    #[test]
    #[ignore = "creates and removes a unique test entry in the local macOS Keychain"]
    fn macos_keychain_round_trip() {
        use super::super::{SshHost, clear_password, reference, save_password};
        let mut host = SshHost {
            host: "pico-keychain-test.invalid".into(),
            user: "test".into(),
            ..Default::default()
        };
        let sample = "  临时 test  ";
        host.credential = save_password(&host, sample).unwrap();
        let key = reference(&host, &host.credential).unwrap();
        let explicit = keychain::read(&key, false).map(Password);
        let silent = keychain::read(&key, true).map(Password);
        clear_password(&host).unwrap();
        assert!(explicit.unwrap().0 == sample.as_bytes());
        assert!(silent.unwrap().0 == sample.as_bytes());
        assert!(keychain::read(&key, true).is_err());
    }
}
