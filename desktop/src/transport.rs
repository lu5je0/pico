//! PTY transport API. Configuration contains only opaque Secret Service references.
//! Platform-specific process control is confined to the Linux backend.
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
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

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteSession {
    pub id: String,
    pub pid: u32,
    pub clients: u32,
    pub rows: u16,
    pub cols: u16,
    pub host: String,
    pub user: String,
    pub port: u16,
    pub last_activity: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relay {
    Off,
    /// Read-only detection. Fall back to ordinary SSH when unavailable.
    Auto(String),
    /// One explicit user confirmation, never a reconnect policy.
    Install(String),
    /// Resume and End never create a new session if the ID is gone.
    Resume(String),
    End(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Local {
        cwd: Option<PathBuf>,
    },
    Ssh {
        host: SshHost,
        jump: Option<SshHost>,
        relay: Relay,
    },
}

#[derive(Debug)]
pub enum Event {
    Data(Vec<u8>),
    Viewport { cols: u16, rows: u16, owner: bool },
    Persistent(String),
    Sessions(Vec<RemoteSession>),
    Exit(String),
}

pub fn session_id() -> String {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .expect("无法读取系统随机数");
    format!("{:032x}", u128::from_ne_bytes(bytes))
}

#[cfg(target_os = "linux")]
mod credentials;
#[cfg(target_os = "linux")]
pub use credentials::{askpass, clear_password, save_password};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod ssh;
#[cfg(target_os = "linux")]
mod viewport;
#[cfg(target_os = "linux")]
pub use linux::Pty;
#[cfg(target_os = "linux")]
pub use ssh::discover;
#[cfg(target_os = "linux")]
pub(crate) use ssh::validate;
