//! PTY transport API. Configuration contains only opaque credential references.
//! Linux and macOS share the worker, OpenSSH and transfer protocol.
use serde::{Deserialize, Serialize};
use std::{io::Read, path::PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshHost {
    pub host: String,
    /// Empty user / port zero leave the selection to OpenSSH.
    pub user: String,
    pub port: u16,
    /// Optional path passed to OpenSSH's -i. Never holds a private key.
    #[serde(serialize_with = "identity_path")]
    pub identity: String,
    // Ignore references to the old per-password system entries.
    #[serde(rename = "vault_credential", skip_serializing_if = "String::is_empty")]
    pub credential: String,
}

fn valid_identity(path: &str) -> bool {
    !path.chars().any(char::is_control) && !path.contains("-----BEGIN")
}

fn identity_path<S: serde::Serializer>(path: &str, serializer: S) -> Result<S::Ok, S::Error> {
    if !valid_identity(path) {
        return Err(serde::ser::Error::custom("密钥字段仅支持文件路径"));
    }
    serializer.serialize_str(path)
}

pub use pico_core::sessions::RemoteSession;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relay {
    Off,
    /// Read-only detection. Fall back to ordinary SSH when unavailable.
    Auto(String),
    /// One explicit user confirmation, never a reconnect policy.
    Install(String),
    /// Resume and End never create a new session if the ID is gone.
    Resume(String),
    /// An existing jump PTY discovered on a gateway, never a new login.
    JoinJump(std::sync::Arc<RemoteSession>),
    End(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    // Another channel on an existing pico ssh login, never a new route.
    Mux {
        link: ssh_cli::Mux,
        cwd: PathBuf,
    },
    Local {
        cwd: Option<PathBuf>,
        relay: Relay,
        launch: Option<Box<control::Launch>>,
    },
    Ssh {
        host: SshHost,
        jump: Option<SshHost>,
        relay: Relay,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitReason {
    LocalEnded,
    ShellExited(std::process::ExitStatus),
    RemoteEnded,
    SshClosed,
    Failed(String),
}

impl std::fmt::Display for ExitReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LocalEnded => f.write_str("本地会话已结束"),
            Self::ShellExited(status) => write!(f, "本地 shell 已退出 · {status}"),
            Self::RemoteEnded => f.write_str("远端会话已结束"),
            Self::SshClosed => f.write_str("SSH 会话已关闭"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

#[derive(Debug)]
pub enum Event {
    Data(Vec<u8>),
    Control(control::Request),
    ProgramStarted,
    SshReady(PathBuf),
    Transfer(Transfer),
    Viewport {
        cols: u16,
        rows: u16,
        owner: bool,
        grouped: bool,
    },
    Persistent(String, Option<PathBuf>),
    Sessions(Vec<RemoteSession>),
    Exit(ExitReason),
}

/// Dialog answers are tied to a single transaction, even after reconnects.
#[derive(Clone, Debug)]
pub enum Transfer {
    Pick {
        id: u64,
        upload: bool,
        name: String,
        size: u64,
    },
    Progress {
        id: u64,
        upload: bool,
        name: String,
        done: u64,
        total: u64,
        bytes_per_second: Option<u64>,
    },
    Finished {
        id: u64,
        success: bool,
        detail: String,
        /// Final local path, only after a verified ZMODEM download was published.
        saved: Option<PathBuf>,
    },
}

pub(crate) mod control;
const SHELL_LOGIN: &str = include_str!("../../server/assets/relay/login.sh");
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod transfer;

pub fn session_id() -> String {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .expect("无法读取系统随机数");
    format!("{:032x}", u128::from_ne_bytes(bytes))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod credentials;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use credentials::{askpass, clear_password, save_password};
pub(crate) mod layouts;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod linux;
mod local;
pub use local::{discover_local, local_cli, stop_local};
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod ssh;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod viewport;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use linux::Pty;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use linux::login_shell;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use ssh::{JumpLogin, cli as ssh_cli, mux, sftp, validate};
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use ssh::{ServiceInfo, ServiceState, discover, service_info, stop_remote};
