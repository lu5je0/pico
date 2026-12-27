//! Read-only session discovery. Standalone checks never drive the UI or install;
//! a live tab queries through its existing authenticated control socket.
use super::super::{RemoteSession, credentials};
use super::{
    Control, Event, LIST, Relay, SshHost, Worker, hostname, linux, port, token, valid_id, validate,
};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listing {
    version: u8,
    sessions: Vec<RemoteSession>,
}

pub(super) fn parse(json: &str) -> Result<Vec<RemoteSession>> {
    let listing: Listing = serde_json::from_str(json)?;
    ensure!(
        listing.version == 1 && listing.sessions.len() <= 24,
        "无效的 Relay Server 会话清单"
    );
    let mut ids = HashSet::new();
    let mut clients = 0;
    for item in &listing.sessions {
        let direct = item.host.is_empty() && item.user.is_empty() && item.port == 0;
        let jump = token(&item.host, true) && token(&item.user, false) && item.port != 0;
        ensure!(
            valid_id(&item.id)
                && ids.insert(&item.id)
                && (1..=i32::MAX as u32).contains(&item.pid)
                && item.clients <= 16
                && item.cols > 0
                && item.rows > 0
                && (1..=253_402_300_799).contains(&item.last_activity)
                && (direct || jump),
            "无效的 Relay Server 会话记录"
        );
        clients += item.clients;
    }
    ensure!(clients <= 44, "Relay Server 客户端数量无效");
    Ok(listing.sessions)
}

pub(super) fn matches_target(item: &RemoteSession, host: &SshHost, via: bool) -> bool {
    if via {
        item.host == hostname(&host.host) && item.user == host.user && item.port == port(host)
    } else {
        item.host.is_empty() && item.user.is_empty() && item.port == 0
    }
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
    let request = |cmd: &str, input: &[u8]| {
        linux::execute(None, control.channel(false, Some(cmd)), input, deadline)
    };
    let (_, state) = control.probe(request)?;
    ensure!(
        matches!(state.as_str(), "RELAY_READY" | "RELAY_SHARED"),
        "服务器未启用共享会话"
    );
    parse(&request(LIST, &[])?)
}

pub(super) fn after_attach(worker: &Worker, control: &Control) {
    let list = control.channel(false, Some(LIST));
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
