//! Local capability for a single authenticated SSH connection. A remote
//! application can report a path, never a host, socket, or SSH option.
use super::{channel_command, linux};
use crate::transport::control;
use anyhow::{Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

const LOGIN: &str = include_str!("../../../../server/assets/relay/login.sh");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mux {
    pub(crate) id: String,
    pub(crate) term: &'static str,
    pub(crate) label: String,
}

impl Mux {
    pub(crate) fn new(id: &str, term: &str, label: &str) -> Result<Self> {
        ensure!(pico_core::sessions::valid_id(id), "无效的 SSH 连接标识");
        ensure!(
            !label.is_empty() && label.len() <= 1024 && !label.chars().any(char::is_control),
            "无效的 SSH 目标"
        );
        let term = match term {
            "xterm-pico" => "xterm-pico",
            linux::COMPAT_TERM => linux::COMPAT_TERM,
            _ => anyhow::bail!("无效的终端类型"),
        };
        Ok(Self {
            id: id.to_owned(),
            term,
            label: label.to_owned(),
        })
    }

    pub(super) fn path(id: &str) -> PathBuf {
        control::directory().join(format!("ssh-{id}"))
    }

    pub(super) fn command(&self, cwd: &Path) -> Result<Command> {
        let mut cmd = channel_command(&Self::path(&self.id), true);
        cmd.arg(login(Some(cwd))?);
        Ok(cmd)
    }
}

pub(super) fn login(cwd: Option<&Path>) -> Result<String> {
    fn quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
    let path = match cwd {
        Some(path) => {
            ensure!(path.is_absolute(), "远端目录必须是绝对路径");
            path.to_str()
                .ok_or_else(|| anyhow::anyhow!("远端路径不是 UTF-8"))?
        }
        None => "",
    };
    Ok(format!("exec sh -c {} pico {}", quote(LOGIN), quote(path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_routes_are_rejected() {
        assert!(Mux::new("../outside", "xterm-pico", "dev").is_err());
        assert!(Mux::new(&"0".repeat(32), "bad", "dev").is_err());
    }

    #[test]
    fn repeated_splits_only_use_the_bound_master() {
        let id = "f".repeat(32);
        let mux = Mux::new(&id, "xterm-pico", "dev").unwrap();
        let cmd = mux.command(Path::new("/tmp/'$(exit)")).unwrap();
        let args = cmd.get_args().collect::<Vec<_>>();
        assert!(args.iter().any(|a| *a == Mux::path(&id)));
        assert!(args.iter().any(|a| *a == "ProxyCommand=false"));
        assert!(
            args.last()
                .unwrap()
                .to_str()
                .unwrap()
                .ends_with(r"pico '/tmp/'\''$(exit)'")
        );
    }
}
