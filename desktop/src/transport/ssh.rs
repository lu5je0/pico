//! OpenSSH owns passwords, passphrases, host-key verification and ~/.ssh/config.
//! One foreground master authenticates the first hop on a real PTY. Its private
//! socket is never shared with another tab. Only that connection sees Relay RPCs.
use super::transfer::Scope;
use super::{
    Event, ExitReason, Relay, SshHost, credentials,
    linux::{self, Terminal, Worker},
    session_id,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use pico_core::sessions::{hostname, token, valid_id};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::{Command, ExitStatus},
    time::{Duration, Instant},
};

pub(crate) mod cli;
#[path = "discovery.rs"]
mod discovery;
pub(crate) mod mux;
pub use discovery::{ServiceInfo, ServiceState, discover, service_info, stop_remote};

// Finder launches apps outside the user's login shell. Use the same system
// OpenSSH for the master, gateway proxy and mux channels on macOS.
#[cfg(target_os = "macos")]
const OPENSSH: &str = "/usr/bin/ssh";
#[cfg(target_os = "linux")]
const OPENSSH: &str = "ssh";

const PROBE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../server/assets/relay/probe.sh"
));
const INSTALL: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../server/assets/relay/install.sh"
));
const UNIT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../server/assets/relay/pico-server.service"
));
const X86: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../server/assets/relay/pico-server-x86_64"
));
const ARM: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../server/assets/relay/pico-server-aarch64"
));
const LIST: &str = r#"PICO_ORIGINS=1 exec "$HOME/.local/bin/pico-server" list --json"#;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Capability {
    Absent,
    Legacy,
    Shared,
    Viewport,
}

// Only new sessions receive a creator label. Do not disclose the hostname.
fn device_hex() -> String {
    "桌面端"
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Capability {
    fn probe(state: &str, install: bool, via: bool) -> Result<Self> {
        Ok(match state {
            "RELAY_READY" => Self::Viewport,
            "RELAY_SHARED" if !install => Self::Shared,
            "RELAY_LEGACY" if !install => Self::Legacy,
            "RELAY_DIRECT" if !install && !via => Self::Legacy,
            "RELAY_SHARED" | "RELAY_LEGACY" | "RELAY_DIRECT" | "RELAY_INSTALL" => Self::Absent,
            _ => bail!("无法确认 pico-server 状态"),
        })
    }

    fn shared(self) -> bool {
        matches!(self, Self::Shared | Self::Viewport)
    }

    fn interactive_command(self, args: &str) -> String {
        let prefix = if self == Self::Viewport {
            "PAWSSH_VIEWPORT=1 PICO_GROUP_RESIZE=1 "
        } else {
            ""
        };
        let mut command = prefix.to_owned();
        if self == Self::Viewport && (args.starts_with("attach ") || args.starts_with("jump ")) {
            let label = device_hex();
            if !label.is_empty() {
                command.push_str(&format!("PICO_ORIGIN={label} "));
            }
        }
        format!(r#"{command}exec "$HOME/.local/bin/pico-server" {args}"#)
    }
}

enum Login {
    Interactive,
    VerifyGateway,
    Batch,
    SilentPassword,
    Password,
}

fn new_password_jump(target: &SshHost, via: bool, relay: &Relay) -> bool {
    via && !target.user.is_empty()
        && !target.credential.is_empty()
        && matches!(relay, Relay::Auto(_) | Relay::Install(_))
}

// A jump PTY reports EOF even if its inner OpenSSH failed authentication.
// Inspect only startup diagnostics of a fresh password jump. A shell's OSC
// title/prompt or any other terminal escape ends this probe.
pub(crate) struct JumpLogin {
    target: String,
    gateway: String,
    line: Vec<u8>,
    remaining: usize,
    rejected: bool,
}

impl JumpLogin {
    pub(crate) fn new(target: &super::Target) -> Option<Self> {
        let super::Target::Ssh {
            host,
            jump: Some(jump),
            relay,
        } = target
        else {
            return None;
        };
        new_password_jump(host, true, relay).then(|| Self {
            target: format!("{}@{}", host.user, hostname(&host.host)),
            gateway: jump.host.clone(),
            line: Vec::new(),
            remaining: 8192,
            rejected: false,
        })
    }

    // Packet boundaries do not necessarily coincide with diagnostic lines.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() > self.remaining || bytes.contains(&0x1b) {
            return false;
        }
        self.remaining -= bytes.len();
        for &byte in bytes {
            if matches!(byte, b'\r' | b'\n') {
                if !self.line.is_empty() {
                    self.rejected = self.denied();
                    self.line.clear();
                }
            } else {
                self.line.push(byte);
            }
        }
        true
    }

    fn denied(&self) -> bool {
        if self.rejected
            && self.line.starts_with(b"Shared connection to ")
            && self.line.ends_with(b" closed.")
        {
            return true;
        }
        self.line
            .strip_prefix(self.target.as_bytes())
            .and_then(|s| s.strip_prefix(b": Permission denied ("))
            .and_then(|s| s.strip_suffix(b")."))
            .is_some_and(|methods| methods.split(|&b| b == b',').any(|m| m == b"password"))
    }

    pub(crate) fn failure(&self, exit: &ExitReason) -> Option<String> {
        let denied = if self.line.is_empty() {
            self.rejected
        } else {
            self.denied()
        };
        (matches!(exit, ExitReason::RemoteEnded) && denied).then(|| {
            let target = &self.target;
            format!(
                "{target} 密码验证失败（经 {}），请在服务器设置中修改或清除目标密码",
                self.gateway
            )
        })
    }
}

fn port(host: &SshHost) -> u16 {
    if host.port == 0 { 22 } else { host.port }
}

pub(crate) fn validate(host: &SshHost, jump: Option<&SshHost>, relay: &Relay) -> Result<()> {
    for endpoint in std::iter::once(host).chain(jump) {
        ensure!(token(hostname(&endpoint.host), true), "SSH 主机名无效");
        ensure!(
            endpoint.user.is_empty() || token(&endpoint.user, false),
            "SSH 用户名无效"
        );
        ensure!(
            super::valid_identity(&endpoint.identity),
            "请提供密钥文件路径"
        );
    }
    match relay {
        Relay::Off => return Ok(()),
        Relay::JoinJump(row) => {
            ensure!(
                jump.is_some() && valid_id(&row.id) && discovery::matches_target(row, host, true),
                "跳板会话与当前目标不符"
            );
        }
        Relay::Install(_) if jump.is_some() && host.user.is_empty() => {
            bail!("跳板持久会话需要指定目标用户名")
        }
        Relay::Auto(id) | Relay::Install(id) | Relay::Resume(id) | Relay::End(id) => {
            ensure!(valid_id(id), "会话 ID 无效");
        }
    }
    Ok(())
}

fn openssh(endpoint: &SshHost) -> Command {
    let mut cmd = Command::new(OPENSSH);
    cmd.env("SSH_ASKPASS_REQUIRE", "never").args([
        "-o",
        "ServerAliveInterval=20",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "ControlPersist=no",
        "-o",
        "ForkAfterAuthentication=no",
    ]);
    if endpoint.port != 0 {
        cmd.arg("-p").arg(endpoint.port.to_string());
    }
    if !endpoint.user.is_empty() {
        cmd.arg("-l").arg(&endpoint.user);
    }
    if !endpoint.identity.is_empty() {
        cmd.arg("-i").arg(&endpoint.identity);
    }
    cmd
}

fn proxy(cmd: &mut Command, gateway: Option<&Control>) {
    if let Some(control) = gateway {
        // The proxy command contains only a generated hex path and OpenSSH's own
        // placeholders. User-supplied paths and credentials never enter shell text.
        cmd.arg("-o").arg(format!(
            "ProxyCommand={OPENSSH} -F /dev/null -S {} -o ProxyCommand=false -o BatchMode=yes -W '[%h]:%p' -- pawssh",
            control.socket.display()
        ));
    }
}

struct Control {
    legacy_path: std::cell::Cell<bool>,
    dir: PathBuf,
    socket: PathBuf,
}

impl Control {
    fn new() -> Result<Self> {
        let dir = PathBuf::from(format!("/tmp/pico-{}", session_id()));
        DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self {
            legacy_path: std::cell::Cell::new(false),
            socket: dir.join("control"),
            dir,
        })
    }

    fn master(&self, first: &SshHost, login: Login, gateway: Option<&Control>) -> Command {
        let mut cmd = openssh(first);
        if matches!(login, Login::Batch | Login::SilentPassword) {
            cmd.args([
                "-T",
                "-oStrictHostKeyChecking=yes",
                "-oClearAllForwardings=yes",
                "-oForwardAgent=no",
                "-oForwardX11=no",
                "-oProxyCommand=none",
                "-oProxyJump=none",
                "-oPermitLocalCommand=no",
                "-oUpdateHostKeys=no",
                "-oConnectTimeout=5",
                "-oConnectionAttempts=1",
            ]);
        }
        if matches!(login, Login::VerifyGateway) {
            // A gateway which may receive the target password must have a
            // verified key even if a user's wildcard SSH config opts out.
            cmd.arg("-oStrictHostKeyChecking=ask");
        } else if matches!(login, Login::Batch) {
            cmd.args(["-oBatchMode=yes", "-oPreferredAuthentications=publickey"]);
        } else if matches!(login, Login::Password | Login::SilentPassword) {
            // Authenticate only to a previously trusted host. All other
            // prompts, including host-key decisions, stay interactive.
            cmd.args([
                "-T",
                "-oStrictHostKeyChecking=yes",
                "-oBatchMode=no",
                "-oPreferredAuthentications=password",
                "-oPasswordAuthentication=yes",
                "-oKbdInteractiveAuthentication=no",
                "-oNumberOfPasswordPrompts=1",
                "-oPermitLocalCommand=no",
                "-oConnectTimeout=10",
            ]);
        }
        proxy(&mut cmd, gateway);
        cmd.args([
            "-N",
            "-o",
            "ControlMaster=yes",
            "-o",
            "RemoteCommand=none",
            "-S",
        ])
        .arg(&self.socket)
        .arg("--")
        .arg(hostname(&first.host));
        cmd
    }

    fn authenticate(
        &self,
        worker: &mut Worker,
        host: &SshHost,
        via: Option<&Control>,
        verify_gateway: bool,
    ) -> Result<Terminal> {
        if !host.credential.is_empty() {
            let reason = match credentials::lookup(worker, host) {
                Ok(password) => match credentials::authenticate(
                    worker,
                    self.master(host, Login::Password, via),
                    &self.socket,
                    &self.dir.join("askpass"),
                    password,
                ) {
                    Ok(tty) => {
                        credentials::authenticated(host);
                        return Ok(tty);
                    }
                    Err(_) => "已读取保存的密码，但 SSH 自动登录失败，请核对主机指纹和密码",
                },
                Err(_) => "未能从本机密码库读取此主机的密码",
            };
            worker.emit(Event::Data(
                format!("\r\n{} · {reason}。请通过 SSH 交互登录。\r\n", host.host).into_bytes(),
            ))?;
        }
        let login = if verify_gateway {
            Login::VerifyGateway
        } else {
            Login::Interactive
        };
        let mut tty = worker.start(self.master(host, login, via))?;
        if let Some(status) = worker.interact(&mut tty, Some(&self.socket), Scope::Raw)? {
            bail!("{}", exit_reason(status, false));
        }
        Ok(tty)
    }

    fn prepare_jump(
        &self,
        worker: &Worker,
        target: &SshHost,
        route: &str,
        shared: bool,
    ) -> Result<()> {
        let reason = if shared {
            let command = format!(r#"exec "$HOME/.local/bin/pico-server" prepare-jump {route}"#);
            match credentials::lookup(worker, target) {
                Ok(password) => match self.request(worker, &command, &password.0) {
                    Ok(reply) if reply.is_empty() => return Ok(()),
                    _ => "跳板机未能接收目标密码",
                },
                Err(_) => "未能从本机密码库读取目标密码",
            }
        } else {
            "跳板机服务不支持转交目标密码"
        };
        worker.emit(Event::Data(
            format!("\r\n{} · {reason}，请在终端登录。\r\n", target.host).into_bytes(),
        ))
    }

    fn channel(&self, tty: bool, command: Option<&str>) -> Command {
        let mut cmd = channel_command(&self.socket, tty);
        if let Some(command) = command {
            if self.legacy_path.get() {
                cmd.arg(command.replace(
                    "$HOME/.local/bin/pico-server",
                    "$HOME/.local/bin/relay-server",
                ));
            } else {
                cmd.arg(command);
            }
        }
        cmd
    }
}
pub(super) fn channel_command(socket: &std::path::Path, tty: bool) -> Command {
    let mut cmd = control_command(socket, tty);
    cmd.args(["--", "pawssh"]);
    cmd
}

// SFTP is a separate channel on the already verified transport. With a
// persistent jump, only its daemon knows which second-hop master to use.
pub(crate) fn sftp(socket: &std::path::Path, jump: Option<&str>) -> Result<Command> {
    let mut cmd = control_command(socket, false);
    if let Some(id) = jump {
        ensure!(valid_id(id), "无效的持久会话");
        cmd.args(["--", "pawssh"])
            .arg(format!(r#"exec "$HOME/.local/bin/pico-server" sftp {id}"#));
    } else {
        cmd.args(["-s", "--", "pawssh", "sftp"]);
    }
    Ok(cmd)
}

fn control_command(socket: &std::path::Path, tty: bool) -> Command {
    let mut cmd = Command::new(OPENSSH);
    // Never let a failed mux request open a second network connection.
    // All host configuration was already applied by the master.
    cmd.args(["-F", "/dev/null", "-S"]).arg(socket).args([
        "-o",
        "ProxyCommand=false",
        "-o",
        "BatchMode=yes",
        "-o",
        "SendEnv=COLORTERM TERM_PROGRAM TERM_PROGRAM_VERSION",
        if tty { "-tt" } else { "-T" },
    ]);
    cmd
}
impl Control {
    fn request(&self, worker: &Worker, cmd: &str, input: &[u8]) -> Result<String> {
        let timeout = if input.len() > 65536 { 120 } else { 20 };
        linux::execute(
            Some(worker),
            self.channel(false, Some(cmd)),
            input,
            Instant::now() + Duration::from_secs(timeout),
        )
    }

    fn probe(
        &self,
        exec: impl Fn(&str, &[u8]) -> Result<String>,
    ) -> Result<(&'static [u8], String)> {
        let platform = exec("uname -sm", &[])?;
        let program = match platform.as_str() {
            "Linux x86_64" | "Linux amd64" => X86,
            "Linux aarch64" | "Linux arm64" => ARM,
            _ => bail!("pico-server 需要 Linux x86_64 或 aarch64"),
        };
        let probe = PROBE.replace(
            "__RELAY_SHA256__",
            &format!("{:x}", Sha256::digest(program)),
        );
        let status = exec("sh -s", probe.as_bytes())?;
        self.legacy_path.set(status.starts_with("OLD_"));
        Ok((
            program,
            status.strip_prefix("OLD_").unwrap_or(&status).to_owned(),
        ))
    }

    fn ready(&self, worker: &Worker, relay: &Relay, via: bool) -> Result<Capability> {
        let (program, state) = self.probe(|cmd, bytes| self.request(worker, cmd, bytes))?;
        let install = matches!(relay, Relay::Install(_));
        let current = Capability::probe(&state, install, via)?;
        // Explicit upgrades also cover compatible patch versions with the same probe result.
        if !install {
            return Ok(current);
        }
        worker.emit(Event::Data(
            "\r\n正在安装 pico-server…\r\n".as_bytes().to_vec(),
        ))?;
        // Only the explicitly confirmed Install variant reaches this branch.
        let script = INSTALL
            .replace("__RELAY_PROGRAM_B64__", &STANDARD.encode(program))
            .replace("__RELAY_UNIT_B64__", &STANDARD.encode(UNIT));
        let result = self.request(worker, "sh -s", script.as_bytes())?;
        match result.lines().last() {
            Some("RELAY_READY") => {
                self.legacy_path.set(false);
                Ok(Capability::Viewport)
            }
            Some("RELAY_PENDING") => {
                worker.emit(Event::Data("\r\n升级待完成，现有持久会话已保留。结束全部持久会话后，请再次安装以启用新版。\r\n本次使用普通 SSH。\r\n".as_bytes().to_vec()))?;
                Ok(Capability::Absent)
            }
            _ => bail!("pico-server 安装未完成"),
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn exit_reason(status: ExitStatus, persistent: bool) -> ExitReason {
    if persistent {
        let message = match status.code() {
            Some(0 | 4) => return ExitReason::RemoteEnded,
            Some(2) => "会话已在其他连接中打开",
            Some(3 | 255) | None => "服务器连接已断开",
            _ => "无法接入远端持久会话",
        };
        ExitReason::Failed(message.into())
    } else if status.success() {
        ExitReason::SshClosed
    } else {
        ExitReason::Failed(format!("SSH 连接已断开 · {status}"))
    }
}

impl Worker {
    pub(super) fn mux_shell(
        &mut self,
        link: &mux::Mux,
        cwd: &std::path::Path,
    ) -> Result<ExitReason> {
        self.terminal(link.command(cwd)?, link.term, None)
    }

    fn ordinary_terminal(&mut self, target: &Control) -> Result<ExitReason> {
        let term = linux::prepare_term(Some(self), target.channel(false, Some("sh -s")));
        self.emit(Event::SshReady(target.socket.clone()))?;
        self.terminal(target.channel(true, Some(&mux::login(None)?)), term, None)
    }

    fn terminal(
        &mut self,
        command: Command,
        term: &str,
        session: Option<(&str, &Control, Capability)>,
    ) -> Result<ExitReason> {
        let mut tty = self.start_with_term(command, term)?;
        if let Some((id, control, capability)) = session {
            self.emit(Event::Persistent(
                id.to_owned(),
                Some(control.socket.clone()),
            ))?;
            if capability.shared() {
                discovery::after_attach(self, control);
            }
        }
        let scope = match session {
            Some((_, _, Capability::Viewport)) => Scope::Viewport,
            Some((_, _, Capability::Shared)) => Scope::Shared,
            _ => Scope::Remote,
        };
        let status = self
            .interact(&mut tty, None, scope)?
            .context("SSH 退出状态丢失")?;
        Ok(exit_reason(status, session.is_some()))
    }

    pub(super) fn ssh(
        &mut self,
        host: &SshHost,
        jump: Option<&SshHost>,
        relay: &Relay,
    ) -> Result<ExitReason> {
        let control = Control::new()?;
        let via = jump.is_some();
        let prepare = new_password_jump(host, via, relay);
        let _master = control.authenticate(self, jump.unwrap_or(host), None, prepare)?;
        let enabled = match relay {
            Relay::Off => Capability::Absent,
            Relay::Auto(_) if via && host.user.is_empty() => Capability::Absent,
            Relay::Auto(_) => control
                .ready(self, relay, via)
                .unwrap_or(Capability::Absent),
            _ => control.ready(self, relay, via)?,
        };
        if matches!(relay, Relay::JoinJump(_)) {
            ensure!(enabled.shared(), "跳板机未启用共享会话");
        }
        if enabled == Capability::Absent {
            ensure!(
                !matches!(relay, Relay::Resume(_) | Relay::End(_)),
                "持久会话暂时不可用"
            );
            if via {
                // Probe the target, not the gateway, over the same authenticated connection.
                let target = Control::new()?;
                let _inner = target.authenticate(self, host, Some(&control), false)?;
                return self.ordinary_terminal(&target);
            }
            return self.ordinary_terminal(&control);
        }
        if enabled.shared() {
            // Re-read on the authenticated connection before consuming a menu selection.
            let selection = match relay {
                Relay::Resume(id) | Relay::End(id) => Some((id, None)),
                Relay::JoinJump(row) => Some((&row.id, Some(row.as_ref()))),
                _ => None,
            };
            if let Some((id, selected)) = selection {
                let sessions = discovery::parse(&control.request(self, LIST, &[])?)?;
                if !discovery::verify_session(&sessions, host, via, id, selected)? {
                    return Ok(ExitReason::RemoteEnded);
                }
            }
        }
        let command = r#"exec "$HOME/.local/bin/pico-server""#;
        let (id, args) = match relay {
            Relay::End(id) => {
                control.request(self, &format!("{command} end {id}"), &[])?;
                return Ok(ExitReason::RemoteEnded);
            }
            Relay::Resume(id) => (id, format!("resume {id}")),
            Relay::JoinJump(row) => (&row.id, format!("resume {}", row.id)),
            Relay::Auto(id) | Relay::Install(id) => {
                if via {
                    let port = port(host);
                    let route = format!("{id} {} {port} {}", hostname(&host.host), host.user);
                    if prepare {
                        control.prepare_jump(self, host, &route, enabled.shared())?;
                    }
                    (id, format!("jump {route}"))
                } else {
                    (id, format!("attach {id}"))
                }
            }
            Relay::Off => unreachable!(),
        };
        let result = self.terminal(
            control.channel(true, Some(&enabled.interactive_command(&args))),
            linux::COMPAT_TERM, // pico-server prepares TERM inside the new session.
            Some((id, &control, enabled)),
        );
        if self.ending() {
            // The master is still alive, including for password and jump sessions.
            // This request must not use the worker cancellation flag.
            let end = control.channel(false, Some(&format!("{command} end {id}")));
            if let Err(err) =
                linux::execute(None, end, &[], Instant::now() + Duration::from_secs(5))
            {
                eprintln!("结束远端会话失败 · {err:#}");
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn probe_selects_binary_per_ssh_control() {
        let control = Control::new().unwrap();
        for (status, binary) in [
            ("OLD_RELAY_READY", "relay-server"),
            ("RELAY_READY", "pico-server"),
        ] {
            let (_, state) = control
                .probe(|cmd, _| {
                    Ok(if cmd == "uname -sm" {
                        "Linux x86_64"
                    } else {
                        status
                    }
                    .to_string())
                })
                .unwrap();
            assert_eq!(state, "RELAY_READY");
            let attach = Capability::Viewport.interactive_command("attach example");
            for command in [LIST, &attach] {
                let ssh = control.channel(false, Some(command));
                let remote = ssh.get_args().last().unwrap().to_str().unwrap();
                assert_eq!(remote, command.replace("pico-server", binary));
            }
        }
    }

    #[test]
    fn viewport_is_only_enabled_for_new_interactive_channels() {
        let previous = Capability::probe("RELAY_SHARED", false, true).unwrap();
        assert_eq!(previous, Capability::Shared);
        assert!(previous.shared());
        assert_eq!(
            Capability::probe("RELAY_SHARED", true, true).unwrap(),
            Capability::Absent
        );
        let current = Capability::probe("RELAY_READY", false, true).unwrap();
        assert!(current.shared());
        for verb in ["attach", "resume", "jump"] {
            let args = format!("{verb} {}", session_id());
            let old = format!(r#"exec "$HOME/.local/bin/pico-server" {args}"#);
            assert_eq!(previous.interactive_command(&args), old);
            let label = device_hex();
            let field = if verb == "resume" || label.is_empty() {
                String::new()
            } else {
                format!("PICO_ORIGIN={label} ")
            };
            assert_eq!(label, "e6a18ce99da2e7abaf");
            assert!(label.bytes().all(|b| b.is_ascii_hexdigit()) && label.len() <= 128);
            assert_eq!(
                current.interactive_command(&args),
                format!("PAWSSH_VIEWPORT=1 PICO_GROUP_RESIZE=1 {field}{old}")
            );
        }
        assert!(LIST.starts_with("PICO_ORIGINS=1 exec "));
    }
    #[test]
    fn disconnects_are_not_session_ends() {
        use std::os::unix::process::ExitStatusExt;
        let status = |code| ExitStatus::from_raw(code << 8);
        assert_eq!(exit_reason(status(0), false), ExitReason::SshClosed);
        for code in [0, 4] {
            assert_eq!(exit_reason(status(code), true), ExitReason::RemoteEnded);
        }
        for code in [1, 2, 3, 255] {
            assert!(matches!(
                exit_reason(status(code), true),
                ExitReason::Failed(_)
            ));
        }
    }

    fn password_jump() -> super::super::Target {
        super::super::Target::Ssh {
            host: SshHost {
                host: "box".into(),
                user: "dev".into(),
                credential: session_id(),
                ..Default::default()
            },
            jump: Some(SshHost {
                host: "gateway".into(),
                ..Default::default()
            }),
            relay: Relay::Auto(session_id()),
        }
    }

    #[test]
    fn password_rejection_survives_fragmentation_and_mux_shutdown() {
        let data = b"dev@box: Permission denied (publickey,password).\r\r\nShared connection to gateway closed.\r\n";
        for split in 0..=data.len() {
            let mut auth = JumpLogin::new(&password_jump()).unwrap();
            assert!(auth.feed(&data[..split]));
            assert!(auth.feed(&data[split..]));
            let message = auth.failure(&ExitReason::RemoteEnded).unwrap();
            assert!(message.contains("dev@box 密码验证失败") && message.contains("经 gateway"));
            assert!(
                auth.failure(&ExitReason::Failed("服务器连接已断开".into()))
                    .is_none()
            );
        }
    }

    #[test]
    fn password_probe_ignores_unrelated_output_and_established_shells() {
        for line in [
            "dev@other: Permission denied (password).\n",
            "dev@box: Permission denied (publickey).\n",
            "cat: file: Permission denied\n",
            "dev@box: Permission denied (password).\r\n$ exit\r\n",
        ] {
            let mut auth = JumpLogin::new(&password_jump()).unwrap();
            assert!(auth.feed(line.as_bytes()));
            assert!(auth.failure(&ExitReason::RemoteEnded).is_none());
        }
        let mut auth = JumpLogin::new(&password_jump()).unwrap();
        assert!(!auth.feed(b"\x1b]0;zsh\x07"));
        let mut auth = JumpLogin::new(&password_jump()).unwrap();
        assert!(!auth.feed(&[b'x'; 8193]));
    }

    #[test]
    fn only_new_persistent_jumps_use_the_saved_target_password() {
        let mut host = SshHost {
            host: "box".into(),
            user: "dev".into(),
            credential: session_id(),
            ..Default::default()
        };
        let auto = Relay::Auto(session_id());
        assert!(new_password_jump(&host, true, &auto));
        assert!(new_password_jump(
            &host,
            true,
            &Relay::Install(session_id())
        ));
        assert!(!new_password_jump(&host, false, &auto));
        assert!(!new_password_jump(&host, true, &Relay::Off));
        assert!(!new_password_jump(
            &host,
            true,
            &Relay::Resume(session_id())
        ));
        assert!(!new_password_jump(&host, true, &Relay::End(session_id())));
        host.credential = format!("{}:{}", session_id(), "b".repeat(64));
        assert!(new_password_jump(&host, true, &auto));
        host.credential.clear();
        assert!(!new_password_jump(&host, true, &auto));
    }
    #[test]
    fn relay_argument_validation() {
        let id = session_id();
        let via = SshHost {
            host: "gw".into(),
            ..Default::default()
        };
        let mut target = SshHost {
            host: "[::1]".into(),
            user: "dev".into(),
            ..Default::default()
        };
        assert_eq!(hostname(&target.host), "::1");
        assert!(validate(&target, Some(&via), &Relay::Install(id.clone())).is_ok());
        assert!(validate(&target, None, &Relay::End(format!("{id};id"))).is_err());
        for invalid in ["-V", "x;y", "$(touch x)", "a b", "host\ncmd", "host'"] {
            target.host = invalid.into();
            assert!(validate(&target, None, &Relay::Auto(id.clone())).is_err());
        }
        target.host = "localhost".into();
        target.identity = "-----BEGIN PRIVATE KEY-----\nnot-a-path".into();
        assert!(validate(&target, None, &Relay::Off).is_err());
        assert!(serde_json::to_string(&target).is_err());
    }
}
