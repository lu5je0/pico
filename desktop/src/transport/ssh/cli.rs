//! In-place shell login. Authentication, host keys and SSH config belong to
//! OpenSSH. This path never opens a GPUI window or talks to pico-server.
pub use super::mux::Mux;
use super::{Control, OPENSSH, linux, mux};
use crate::transport::{control, local, session_id};
use anyhow::{Context, Result};
use std::{
    ffi::{OsStr, OsString},
    io::IsTerminal,
    os::unix::{ffi::OsStrExt, process::CommandExt},
    process::{Child, Command, ExitStatus},
    thread,
    time::Duration,
};

pub const HELP: &str = "pico ssh [SSH 选项] [用户@]主机 [命令 ...]
  在当前终端登录，使用系统 OpenSSH 和 ~/.ssh/config。
  交互登录自动准备 xterm-pico，失败时使用 xterm-256color。
  非交互命令和转发直接交给 ssh。使用 -t 为远程命令请求终端。

  pico ssh dev
  pico ssh -p 2222 -i ~/.ssh/id_ed25519 user@example.org
  pico ssh -J gateway dev";

// Recognize the destination without interpreting or quoting any host, path
// or remote command. Non-session modes must never run an installer.
struct Login {
    host: usize,
    session_options: Vec<OsString>,
}

fn login(args: &[OsString], stdin_tty: bool) -> Option<Login> {
    let mut session_options = Vec::new();
    let mut tty = None;
    let mut i = 0;
    'options: while let Some(arg) = args.get(i) {
        let bytes = arg.as_bytes();
        if bytes == b"--" {
            session_options.push(arg.clone());
            i += 1;
            break;
        }
        if !bytes.starts_with(b"-") || bytes == b"-" {
            break;
        }
        let first = i;
        for (j, &flag) in bytes.iter().enumerate().skip(1) {
            match flag {
                b't' => tty = Some(true),
                b'T' => tty = Some(false),
                b'4' | b'6' | b'A' | b'a' | b'C' | b'g' | b'K' | b'k' | b'n' | b'q' | b'v'
                | b'X' | b'x' | b'Y' | b'y' => {}
                b'B' | b'b' | b'c' | b'D' | b'E' | b'e' | b'F' | b'I' | b'i' | b'J' | b'L'
                | b'l' | b'm' | b'o' | b'P' | b'p' | b'R' | b'w' => {
                    let value = if j + 1 == bytes.len() {
                        i += 1;
                        args.get(i)?.as_os_str()
                    } else {
                        OsStr::from_bytes(&bytes[j + 1..])
                    };
                    if flag == b'o' {
                        let opt = value.to_string_lossy().to_ascii_lowercase();
                        let mut parts = opt.split(['=', ' ', '\t']).filter(|s| !s.is_empty());
                        match (parts.next(), parts.next()) {
                            (Some("requesttty"), Some("force" | "yes")) => tty = Some(true),
                            (Some("requesttty"), Some("no")) => tty = Some(false),
                            (
                                Some(
                                    "sessiontype"
                                    | "controlpath"
                                    | "controlmaster"
                                    | "controlpersist"
                                    | "forkafterauthentication",
                                ),
                                _,
                            ) => return None,
                            _ => {}
                        }
                    }
                    // The master already opened the jump. -J conflicts with the
                    // slave's ProxyCommand=false (no independent second login).
                    if flag == b'J' {
                        if j > 1 {
                            session_options.push(OsStr::from_bytes(&bytes[..j]).to_owned());
                        }
                        i += 1;
                        continue 'options;
                    }
                    break;
                }
                _ => return None,
            }
        }
        session_options.extend_from_slice(&args[first..=i]);
        i += 1;
    }
    args.get(i)?;
    tty.unwrap_or(stdin_tty && i + 1 == args.len())
        .then_some(Login {
            host: i,
            session_options,
        })
}

struct Master(Child);
impl Drop for Master {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn status(s: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(1))
}

pub fn run(args: Vec<OsString>) -> Result<i32> {
    if args.is_empty() || matches!(args[0].as_bytes(), b"--help" | b"-h") {
        println!("{HELP}");
        return Ok(if args.is_empty() { 2 } else { 0 });
    }
    let Some(plan) = login(&args, std::io::stdin().is_terminal()) else {
        return Err(Command::new(OPENSSH).args(args).exec()).context("无法执行 ssh");
    };
    let integrated = args.len() == plan.host + 1 && std::env::var_os(control::ENV).is_some();
    // In a Pico pane, OpenSSH detaches after authentication and counts its
    // channels. A split can outlive the shell which authenticated the master.
    let private = if integrated {
        local::private(&control::directory())?;
        None
    } else {
        Some(Control::new()?)
    };
    let id = session_id();
    let socket = private
        .as_ref()
        .map_or_else(|| Mux::path(&id), |c| c.socket.clone());
    let mut cmd = Command::new(OPENSSH);
    cmd.arg("-S")
        .arg(&socket)
        .args(["-N", "-oControlMaster=yes", "-oRemoteCommand=none"]);
    if integrated {
        cmd.args(["-f", "-oControlPersist=10s"]);
    } else {
        cmd.args(["-oControlPersist=no", "-oForkAfterAuthentication=no"]);
    }
    let mut master = Master(
        cmd.args(&args[..=plan.host])
            .spawn()
            .context("无法启动 ssh")?,
    );
    if integrated {
        let s = master.0.wait()?;
        if !s.success() {
            return Ok(status(s));
        }
    } else {
        while !socket.exists() {
            if let Some(s) = master.0.try_wait()? {
                return Ok(status(s));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    let mut probe = super::channel_command(&socket, false);
    probe.arg("sh -s");
    let term = linux::prepare_term(None, probe);
    let _lease = if integrated {
        let link = Mux::new(&id, term, &args[plan.host].to_string_lossy())?;
        Some(control::register_ssh(&link)?)
    } else {
        None
    };
    let mut client = Command::new(OPENSSH);
    if integrated {
        client.arg("-tt");
    }
    client
        .arg("-S")
        .arg(&socket)
        .args([
            "-oControlMaster=no",
            "-oProxyCommand=false",
            "-oPermitLocalCommand=no",
            "-oClearAllForwardings=yes",
        ])
        .args(plan.session_options)
        .args(&args[plan.host..])
        .env("TERM", term)
        .env("TERM_PROGRAM", "pico")
        .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"))
        .env("COLORTERM", "truecolor");
    if integrated {
        client.arg(mux::login(None)?);
    }
    let result = client.status().context("无法打开 SSH 终端")?;
    Ok(status(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(a: &[&str]) -> Option<Login> {
        login(&a.iter().map(OsString::from).collect::<Vec<_>>(), true)
    }

    #[test]
    fn options_and_jump_preserve_arguments() {
        let p = parse(&[
            "-vJ",
            "user@jump",
            "-p22",
            "-i",
            "id with spaces",
            "--",
            "user@host",
        ])
        .unwrap();
        assert_eq!(p.host, 6);
        assert_eq!(
            p.session_options,
            ["-v", "-p22", "-i", "id with spaces", "--"]
        );
        let p = parse(&["-Jjump", "dest"]).unwrap();
        assert_eq!(p.host, 1);
        assert!(p.session_options.is_empty());
        assert_eq!(
            parse(&["-o", "RequestTTY=force", "host", "top"])
                .unwrap()
                .host,
            2
        );
        assert_eq!(parse(&["-tt", "host", "top"]).unwrap().host, 1);
        assert_eq!(parse(&["alias"]).unwrap().host, 0);
    }

    #[test]
    fn noninteractive_invocations_go_directly_to_openssh() {
        assert!(login(&[OsString::from("host")], false).is_none());
        for args in [
            &["-T", "host"][..],
            &["-p", "22", "host", "printf", "%s"],
            &["-G", "host"],
            &["-NT", "-L8080:localhost:80", "host"],
            &["-O", "check", "host"],
            &["-W", "host:80", "jump"],
            &["-oRequestTTY=no", "host"],
            &["-p"],
            &["-J", "jump"],
        ] {
            assert!(parse(args).is_none(), "{args:?}");
        }
    }
}
