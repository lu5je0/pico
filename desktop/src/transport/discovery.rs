//! Non-interactive discovery and explicit stop. Standalone checks never drive the UI or install;
//! a live tab queries through its existing authenticated control socket.
use super::super::{RemoteSession, Target, credentials};
use super::{Control, Event, LIST, Relay, SshHost, Worker, linux, port, validate};
use anyhow::{Result, ensure};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

const GROUP_LIST: &str = r#"PICO_ORIGINS=1 "$HOME/.local/bin/pico-server" list --json && { f="${XDG_STATE_HOME:-$HOME/.local/state}/pico/layouts-v1"; if [ -f "$f" ]; then printf '\nPICO-LAYOUTS-1\n'; head -c 32769 "$f"; fi; }"#;

pub(super) fn parse(json: &str) -> Result<Vec<RemoteSession>> {
    Ok(pico_core::sessions::parse(json)?)
}

pub(super) fn matches_target(item: &RemoteSession, host: &SshHost, via: bool) -> bool {
    item.matches_target(via, &host.host, &host.user, port(host))
}

// The deadline also bounds waiting for a slot when many saved hosts refresh.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Permit;
impl Permit {
    fn acquire(deadline: Instant) -> Result<Self> {
        loop {
            ensure!(Instant::now() < deadline, "会话查询繁忙");
            let count = ACTIVE.load(Ordering::Acquire);
            if count < 2
                && ACTIVE
                    .compare_exchange(count, count + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Ok(Self);
            }
            thread::sleep(Duration::from_millis(40));
        }
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Release);
    }
}

/// Blocking, for a background executor. Authenticate only the specified first hop
/// and only when OpenSSH already trusts its host key and can log in unattended.
pub fn discover(first: &SshHost) -> Result<Vec<RemoteSession>> {
    inspect(first, None)
}

struct Stop<'a> {
    host: &'a SshHost,
    via: bool,
    id: &'a str,
    selected: Option<&'a RemoteSession>,
}

pub fn stop_remote(target: &Target, id: &str) -> Result<()> {
    let Target::Ssh { host, jump, relay } = target else {
        anyhow::bail!("请选择远端会话");
    };
    validate(host, jump.as_ref(), &Relay::End(id.to_owned()))?;
    let selected = match relay {
        Relay::JoinJump(row) => Some(row.as_ref()),
        _ => None,
    };
    inspect(
        jump.as_ref().unwrap_or(host),
        Some(Stop {
            host,
            via: jump.is_some(),
            id,
            selected,
        }),
    )?;
    Ok(())
}

// The control master and query permit must outlive every channel on this login.
fn with_login<T>(first: &SshHost, query: impl FnOnce(&Control, Instant) -> Result<T>) -> Result<T> {
    validate(first, None, &Relay::Off)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let _permit = Permit::acquire(deadline)?;
    let control = Control::new()?;
    let password = credentials::silent(first, deadline);
    let login = if password.is_some() {
        super::Login::SilentPassword
    } else {
        super::Login::Batch
    };
    let mut cmd = control.master(first, login, None);
    let mut helper = password
        .map(|secret| credentials::Askpass::bind(&mut cmd, &control.dir.join("askpass"), secret))
        .transpose()?;
    let _master = linux::Process::connect(cmd, &control.socket, deadline, |pid| {
        if let Some(helper) = helper.as_mut() {
            helper.poll(pid)?;
        }
        Ok(())
    })?;
    if helper.is_some() {
        credentials::authenticated(first);
    }
    drop(helper);
    query(&control, deadline)
}

pub struct ServiceInfo {
    pub user: String,
    pub state: ServiceState,
}

#[derive(Debug, PartialEq)]
pub enum ServiceState {
    Missing,
    Unavailable,
    Running {
        installed_version: Option<String>,
        legacy: bool,
    },
}

// Only a verified, responding executable may be asked for its version.
// RELAY_INSTALL alone cannot distinguish a missing file from a stopped or unknown binary.
pub fn service_info(first: &SshHost) -> Result<ServiceInfo> {
    with_login(first, |control, deadline| {
        let request = |cmd: &str, input: &[u8]| {
            linux::execute(None, control.channel(false, Some(cmd)), input, deadline)
        };
        let (_, status) = control.probe(request)?;
        let state = service_state(&status, |cmd| request(cmd, &[]))?;
        let user = request("id -un", &[])?;
        ensure!(
            !user.is_empty() && !user.chars().any(char::is_control),
            "无法确认登录账号"
        );
        Ok(ServiceInfo { user, state })
    })
}

fn service_state(status: &str, request: impl Fn(&str) -> Result<String>) -> Result<ServiceState> {
    match status {
        "RELAY_INSTALL" => {
            let exists = request(
                r#"for f in "$HOME/.local/bin/pico-server" "$HOME/.local/bin/relay-server"; do if [ -e "$f" ] || [ -L "$f" ]; then echo present; exit 0; fi; done; echo missing"#,
            )?;
            match exists.as_str() {
                "missing" => Ok(ServiceState::Missing),
                "present" => Ok(ServiceState::Unavailable),
                _ => anyhow::bail!("无法确认服务安装状态"),
            }
        }
        "RELAY_READY" | "RELAY_SHARED" | "RELAY_LEGACY" | "RELAY_DIRECT" => {
            let version =
                request(r#""$HOME/.local/bin/pico-server" version 2>/dev/null || echo unknown"#)?;
            let installed_version = version
                .split_whitespace()
                .last()
                .filter(|v| v.len() <= 32 && v.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
                .map(str::to_owned);
            Ok(ServiceState::Running {
                installed_version,
                legacy: status != "RELAY_READY",
            })
        }
        _ => anyhow::bail!("无法确认会话服务状态"),
    }
}

// Run both operations over one authenticated control socket. No interactive
// terminal, password prompt, installer, or fallback shell for a stop request.
fn inspect(first: &SshHost, stop: Option<Stop<'_>>) -> Result<Vec<RemoteSession>> {
    with_login(first, |control, deadline| {
        let request = |cmd: &str, input: &[u8]| {
            linux::execute(None, control.channel(false, Some(cmd)), input, deadline)
        };
        let (_, state) = control.probe(request)?;
        ensure!(
            matches!(state.as_str(), "RELAY_READY" | "RELAY_SHARED"),
            "服务器未启用共享会话"
        );
        let rows = parse(&request(
            if stop.is_some() { LIST } else { GROUP_LIST },
            &[],
        )?)?;
        if let Some(Stop {
            host,
            via,
            id,
            selected,
        }) = stop
        {
            if verify_session(&rows, host, via, id, selected)? {
                request(
                    &format!(r#"exec "$HOME/.local/bin/pico-server" end {id}"#),
                    &[],
                )?;
            }
        }
        Ok(rows)
    })
}

pub(super) fn verify_session(
    rows: &[RemoteSession],
    host: &SshHost,
    via: bool,
    id: &str,
    selected: Option<&RemoteSession>,
) -> Result<bool> {
    // A verified complete listing can prove a local handle has expired.
    let Some(found) = rows.iter().find(|row| row.id == id) else {
        return Ok(false);
    };
    ensure!(matches_target(found, host, via), "远端会话与当前目标不符");
    if let Some(row) = selected {
        ensure!(row.same_jump(found), "跳板会话已更换，请刷新");
    }
    Ok(true)
}

pub(super) fn after_attach(worker: &Worker, control: &Control) {
    let list = control.channel(false, Some(GROUP_LIST));
    worker.query(move || {
        // Allow the interactive channel to register before taking a snapshot.
        thread::sleep(Duration::from_millis(300));
        let deadline = Instant::now() + Duration::from_secs(5);
        let _permit = Permit::acquire(deadline)?;
        let reply = linux::execute(None, list, &[], deadline)?;
        Ok(Event::Sessions(parse(&reply)?))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn service_probe_never_runs_unverified_programs() {
        for (reply, expected) in [
            ("missing", ServiceState::Missing),
            ("present", ServiceState::Unavailable),
        ] {
            let state = service_state("RELAY_INSTALL", |cmd| {
                assert!(cmd.contains("[ -e"));
                assert!(!cmd.contains(" version"));
                Ok(reply.to_owned())
            })
            .unwrap();
            assert_eq!(state, expected);
        }
        assert!(service_state("RELAY_INSTALL", |_| Ok("unexpected".into())).is_err());
        assert!(service_state("RELAY_INSTALL", |_| anyhow::bail!("SSH closed")).is_err());
        assert!(service_state("unexpected", |_| panic!()).is_err());
    }

    #[test]
    fn installed_version_does_not_determine_running_capabilities() {
        for state in [
            "RELAY_READY",
            "RELAY_SHARED",
            "RELAY_LEGACY",
            "RELAY_DIRECT",
        ] {
            let result = service_state(state, |cmd| {
                assert!(cmd.contains(" version"));
                Ok("pico-server 1.3.13".into())
            })
            .unwrap();
            assert_eq!(
                result,
                ServiceState::Running {
                    installed_version: Some("1.3.13".into()),
                    legacy: state != "RELAY_READY",
                }
            );
        }
        assert_eq!(
            service_state("RELAY_DIRECT", |_| Ok("unknown".into())).unwrap(),
            ServiceState::Running {
                installed_version: None,
                legacy: true
            }
        );
    }

    #[test]
    fn validates_routes_before_resume() {
        let mut host = SshHost {
            host: "[::1]".into(),
            user: "dev".into(),
            ..Default::default()
        };
        let mut data = json!({"version":1,"sessions":[
            {"id":"a".repeat(32),"pid":123,"clients":0,"rows":24,"cols":80,"host":"","user":"","port":0,"last_activity":1780000000},
            {"id":"b".repeat(32),"pid":124,"clients":2,"rows":25,"cols":85,"host":"::1","user":"dev","port":22,"last_activity":1780000001}
        ]});
        let list = parse(&data.to_string()).unwrap();
        assert!(verify_session(&list, &host, true, &"b".repeat(32), None).unwrap());
        assert!(!verify_session(&list, &host, true, &"c".repeat(32), None).unwrap());
        assert!(verify_session(&list, &host, true, &"a".repeat(32), None).is_err());
        let mut selected = list[1].clone();
        selected.clients = 0;
        selected.cols = 80;
        let verify =
            |row: &RemoteSession| verify_session(&list, &host, true, &list[1].id, Some(row));
        assert!(verify(&selected).unwrap());
        selected.pid += 1;
        assert!(verify(&selected).is_err());
        selected.pid -= 1;
        selected.host = "another".into();
        assert!(verify(&selected).is_err());
        assert!(matches_target(&list[0], &host, false));
        assert!(!matches_target(&list[0], &host, true));
        assert!(matches_target(&list[1], &host, true));
        assert!(!matches_target(&list[1], &host, false));
        host.port = 55;
        assert!(!matches_target(&list[1], &host, true));
        for (key, bad) in [
            ("id", json!("a".repeat(32))),
            ("id", json!("F".repeat(32))),
            ("pid", json!(0)),
            ("clients", json!(17)),
            ("user", json!("")),
            ("port", json!(0)),
            ("host", json!("foo;bar")),
            ("rows", json!(0)),
            ("cols", json!(-1)),
            ("last_activity", json!(0)),
            ("unknown", json!(1)),
        ] {
            let mut broken = data.clone();
            broken["sessions"][1][key] = bad;
            assert!(parse(&broken.to_string()).is_err(), "{key}");
        }
        data["version"] = json!(2);
        assert!(parse(&data.to_string()).is_err());
    }
}
