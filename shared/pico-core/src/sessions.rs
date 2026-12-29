//! Read-only pico-server list v1. Each listing is scoped to one authenticated
//! first-hop account. These fields describe an existing PTY, never a new login.
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt, net::Ipv6Addr};

// Limits mirror server/src/relay.h and the four control slots reserved by
// server/src/protocol.inc. Keep the transport limit even for invalid JSON.
const MAX_LIST_BYTES: usize = 65_536;
const MAX_SESSIONS: usize = 24;
pub const MAX_CLIENTS: u32 = 16;
const MAX_TOTAL_CLIENTS: u32 = 48 - 4;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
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
    // Optional UTF-8 device label. Display only, never part of routing or trust.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub origin_hex: String,
    // Presentation metadata only. A route always comes from the verified list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Layout>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listing {
    version: u8,
    sessions: Vec<Object<RemoteSession>>,
}

// Serde structs also accept positional arrays. The v1 protocol only accepts
// objects, including at the top level. Preserve serde's duplicate-key checks.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        struct Map<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Map<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        decoder.deserialize_map(Map::<T>(std::marker::PhantomData))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidListing;

impl fmt::Display for InvalidListing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never include arbitrary remote output in errors presented by the UI.
        f.write_str("无法识别远端会话列表")
    }
}

impl std::error::Error for InvalidListing {}

pub fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Match the literal arguments accepted by the pico-server. No flags, shell
/// expansions, escaping or bracketed hosts are valid on the wire.
pub fn token(value: &str, host: bool) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b) || (host && b == b':'))
}

/// Only unwrap a locally configured bracket pair around a valid IPv6 literal.
pub fn hostname(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .filter(|inner| inner.parse::<Ipv6Addr>().is_ok())
        .unwrap_or(host)
}

impl RemoteSession {
    pub fn creator(&self) -> Option<String> {
        let hex = &self.origin_hex;
        if hex.is_empty() || hex.len() > 128 || hex.len() % 2 != 0 || !hex.is_ascii() {
            return None;
        }
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let name = String::from_utf8(bytes).ok()?;
        if name.trim().is_empty()
            || name.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return None;
        }
        Some(name)
    }

    fn direct(&self) -> bool {
        self.port == 0 && self.host.is_empty() && self.user.is_empty()
    }

    fn valid(&self) -> bool {
        valid_id(&self.id)
            && (1..=i32::MAX as u32).contains(&self.pid)
            && self.clients <= MAX_CLIENTS
            && self.rows > 0
            && self.cols > 0
            && (1..=253_402_300_799).contains(&self.last_activity)
            && (self.direct()
                || (self.port != 0 && token(&self.host, true) && token(&self.user, false)))
    }

    /// Caller must first bind the list to the authenticated first-hop profile.
    /// Pass the effective port, resolving any local defaults in the transport.
    pub fn matches_target(&self, via: bool, host: &str, user: &str, port: u16) -> bool {
        if !via {
            return self.direct();
        }
        self.port != 0
            && self.port == port
            && self.user == user
            && self.host.eq_ignore_ascii_case(hostname(host))
    }

    /// Resume-only route without a saved target. Re-read on the original
    /// authenticated gateway and require the selected process and exact
    /// destination. Resizing, activity and the viewer count may change.
    pub fn same_jump(&self, fresh: &Self) -> bool {
        self.port != 0
            && self.id == fresh.id
            && self.pid == fresh.pid
            && self.host == fresh.host
            && self.user == fresh.user
            && self.port == fresh.port
    }
}

/// Each path is a sequence of (branch, left/top fraction in thousandths).
/// The same parent ratio is present on both branches, so removing a dead
/// pane never requires following an ID to another SSH account.
pub(crate) fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4 * 32
        && path.len() % 4 == 0
        && path.as_bytes().chunks_exact(4).all(|c| {
            b"LRUD".contains(&c[0]) && c[1..].iter().all(u8::is_ascii_digit) && &c[1..] != b"000"
        })
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub group: String,
    pub focus: bool,
    pub path: String,
}
impl Layout {
    pub fn valid(&self) -> bool {
        valid_id(&self.group) && valid_path(&self.path)
    }
    pub fn label(&self) -> String {
        self.path
            .bytes()
            .step_by(4)
            .map(|c| match c {
                b'L' => '左',
                b'R' => '右',
                b'U' => '上',
                _ => '下',
            })
            .collect()
    }
}
pub const LAYOUT_SEPARATOR: &str = "\nPICO-LAYOUTS-1\n";
pub fn annotate(rows: &mut [RemoteSession], data: &str) -> Result<(), InvalidListing> {
    if data.len() > 32768 {
        return Err(InvalidListing);
    }
    for line in data.lines() {
        let mut f = line.split_ascii_whitespace();
        let (Some(id), Some(group), Some(path), None) = (f.next(), f.next(), f.next(), f.next())
        else {
            return Err(InvalidListing);
        };
        let Some(row) = rows.iter_mut().find(|r| r.id == id) else {
            continue;
        };
        let (focus, path) = match path.as_bytes().first() {
            Some(b'0') => (false, &path[1..]),
            Some(b'1') => (true, &path[1..]),
            _ => return Err(InvalidListing),
        };
        let layout = Layout {
            group: group.to_owned(),
            focus,
            path: path.to_owned(),
        };
        if row.layout.is_some() || !layout.valid() {
            return Err(InvalidListing);
        }
        row.layout = Some(layout);
    }
    for (i, r) in rows.iter().enumerate() {
        let Some(a) = &r.layout else { continue };
        for b in rows[..i]
            .iter()
            .filter_map(|r| r.layout.as_ref())
            .filter(|b| b.group == a.group)
        {
            let branches = a
                .path
                .as_bytes()
                .chunks_exact(4)
                .zip(b.path.as_bytes().chunks_exact(4));
            let divergent = branches.into_iter().find(|(x, y)| x != y);
            if a.focus && b.focus
                || !divergent.is_some_and(|(x, y)| {
                    x[1..] == y[1..]
                        && matches!(
                            (x[0], y[0]),
                            (b'L', b'R') | (b'R', b'L') | (b'U', b'D') | (b'D', b'U')
                        )
                })
            {
                return Err(InvalidListing);
            }
        }
    }
    Ok(())
}
pub fn parse(json: &str) -> Result<Vec<RemoteSession>, InvalidListing> {
    if json.len() > MAX_LIST_BYTES {
        return Err(InvalidListing);
    }
    let (json, layouts) = json.split_once(LAYOUT_SEPARATOR).unwrap_or((json, ""));
    let Object(mut listing): Object<Listing> =
        serde_json::from_str(json).map_err(|_| InvalidListing)?;
    if listing.version != 1 || listing.sessions.len() > MAX_SESSIONS {
        return Err(InvalidListing);
    }
    let mut ids = HashSet::new();
    let mut clients = 0;
    for Object(row) in &mut listing.sessions {
        // A malformed display label must not hide other recoverable sessions.
        if !row.origin_hex.is_empty() && row.creator().is_none() {
            row.origin_hex.clear();
        }
        if row.layout.is_some() || !row.valid() || !ids.insert(&row.id) {
            return Err(InvalidListing);
        }
        clients += row.clients;
    }
    if clients > MAX_TOTAL_CLIENTS {
        return Err(InvalidListing);
    }
    let mut rows: Vec<_> = listing
        .sessions
        .into_iter()
        .map(|Object(row)| row)
        .collect();
    annotate(&mut rows, layouts)?;
    Ok(rows)
}

#[cfg(feature = "ffi")]
mod ffi {
    use super::*;
    use std::ffi::{CStr, CString, c_char};
    use std::ptr;

    // JNI owns each input string for the duration of one call. The listing
    // and every accepted target field are ASCII, including the returned JSON.
    unsafe fn input<'a>(s: *const c_char) -> Option<&'a str> {
        if s.is_null() {
            return None;
        }
        unsafe { CStr::from_ptr(s) }.to_str().ok()
    }

    fn entry(s: &str) -> Option<RemoteSession> {
        let Object(item): Object<RemoteSession> = serde_json::from_str(s).ok()?;
        item.valid().then_some(item)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pico_sessions_plan(json: *const c_char) -> *mut c_char {
        unsafe { input(json) }
            .and_then(crate::splits::request)
            .and_then(|bytes| CString::new(bytes).ok())
            .map_or(ptr::null_mut(), CString::into_raw)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pico_sessions_parse(json: *const c_char) -> *mut c_char {
        unsafe { input(json) }
            .and_then(|s| parse(s).ok())
            .and_then(|items| serde_json::to_vec(&items).ok())
            .and_then(|bytes| CString::new(bytes).ok())
            .map_or(ptr::null_mut(), CString::into_raw)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pico_sessions_free(value: *mut c_char) {
        if !value.is_null() {
            // SAFETY: JNI returns the unmodified result of pico_sessions_parse once.
            drop(unsafe { CString::from_raw(value) });
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pico_sessions_matches_target(
        row: *const c_char,
        via: bool,
        host: *const c_char,
        user: *const c_char,
        port: i32,
    ) -> bool {
        let (Some(row), Some(host), Some(user), Ok(port)) = (unsafe {
            (
                input(row).and_then(entry),
                input(host),
                input(user),
                u16::try_from(port),
            )
        }) else {
            return false;
        };
        row.matches_target(via, host, user, port)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pico_sessions_same_jump(
        selected: *const c_char,
        fresh: *const c_char,
    ) -> bool {
        let (Some(a), Some(b)) = (unsafe {
            (
                input(selected).and_then(entry),
                input(fresh).and_then(entry),
            )
        }) else {
            return false;
        };
        a.same_jump(&b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn row(n: usize) -> Value {
        json!({
            "id": format!("{n:032x}"), "pid": 101, "clients": 1, "cols": 80,
            "rows": 24, "host": "BOX.local", "user": "Dev", "port": 22,
            "last_activity": 1_780_000_000u64
        })
    }

    fn list(rows: Vec<Value>) -> Result<Vec<RemoteSession>, InvalidListing> {
        parse(&json!({"version": 1, "sessions": rows}).to_string())
    }

    #[test]
    fn grouped_layouts_are_scoped_and_checked() {
        let json = json!({"version":1,"sessions":[row(1),row(2)]}).to_string();
        let parse_pair = |a: &str, b: &str| {
            parse(&format!(
                "{json}{LAYOUT_SEPARATOR}{:032x} {:032x} {a}\n{:032x} {:032x} {b}\n",
                1, 4, 2, 4
            ))
        };
        let r = parse_pair("0L640", "1R640U375").unwrap();
        let item = r[1].layout.as_ref().unwrap();
        assert_eq!(item.label(), "右上");
        assert!(item.focus);
        for invalid in [
            "1L640",
            "1L640D500",
            "1R639",
            "1U640",
            "1R000",
            "1R64",
            "1R6;0",
        ] {
            assert!(parse_pair("0L640", invalid).is_err())
        }
        assert!(parse_pair("1L640", "1R640").is_err());
    }
    #[test]
    fn creator_is_optional_bounded_and_never_changes_the_route() {
        let old = list(vec![row(1)]).unwrap().remove(0);
        assert!(old.creator().is_none());
        let mut new = row(1);
        new["origin_hex"] = json!("e6898be69cba");
        let session = list(vec![new.clone()]).unwrap().remove(0);
        assert_eq!(session.creator().as_deref(), Some("手机"));
        assert!(session.same_jump(&old));
        for bad in ["ab0", "ff", "0a", "e280ae", &"61".repeat(65)] {
            new["origin_hex"] = json!(bad);
            assert!(list(vec![new.clone()]).unwrap()[0].origin_hex.is_empty());
        }
    }

    #[test]
    fn rejects_ambiguous_or_unbounded_input() {
        for s in [
            r#"{"version":1,"version":1,"sessions":[]}"#,
            r#"{"version":1,"sessions":[],"extra":null}"#,
            r#"{"version":1,"sessions":[]}trailing"#,
            r#"{"version":1,"sessions":[["00000000000000000000000000000000",1,1,24,80,"","",0,1]]}"#,
            "[1,[]]",
        ] {
            assert!(parse(s).is_err());
        }
        let empty = r#"{"version":1,"sessions":[]}"#;
        assert!(parse(empty).unwrap().is_empty());
        assert!(parse(&(empty.to_owned() + &" ".repeat(MAX_LIST_BYTES))).is_err());
        assert!(list(vec![row(0), row(0)]).is_err());
        assert!(list((0..24).map(row).collect()).is_ok());
        assert!(list((0..25).map(row).collect()).is_err());
        let mut crowded = vec![row(0), row(1), row(2)];
        for r in &mut crowded {
            r["clients"] = json!(15);
        }
        assert!(list(crowded.clone()).is_err());
        crowded[2]["clients"] = json!(14);
        assert!(list(crowded).is_ok());
    }

    #[test]
    fn rejects_invalid_fields_before_they_reach_a_client() {
        for (key, bad) in [
            ("id", json!("A".repeat(32))),
            ("id", json!("a".repeat(31))),
            ("pid", json!(2_147_483_648u32)),
            ("clients", json!(17)),
            ("host", json!("bad;host")),
            ("host", json!("a".repeat(256))),
            ("host", json!("[::1]")),
            ("user", json!("user:name")),
            ("user", json!("-oProxyCommand")),
            ("user", json!("name\u{0}hidden")),
            ("port", json!(0)),
            ("port", json!(65536)),
            ("cols", json!(0)),
            ("rows", json!(0.1)),
            ("last_activity", json!(253_402_300_800u64)),
        ] {
            let mut r = row(1);
            r[key] = bad;
            assert!(list(vec![r]).is_err(), "{key}");
        }
    }

    #[test]
    fn saved_routes_respect_user_port_and_ipv6() {
        let mut direct = row(1);
        direct["host"] = json!("");
        direct["user"] = json!("");
        direct["port"] = json!(0);
        let mut ipv6 = row(3);
        ipv6["host"] = json!("2001:db8::1");
        let sessions = list(vec![direct, row(2), ipv6]).unwrap();
        assert!(sessions[0].matches_target(false, "gateway", "dev", 22));
        assert!(!sessions[0].matches_target(true, "", "", 0));
        assert!(!sessions[1].matches_target(false, "box.local", "Dev", 22));
        assert!(sessions[1].matches_target(true, "box.local", "Dev", 22));
        assert!(!sessions[1].matches_target(true, "box.local", "dev", 22));
        assert!(!sessions[1].matches_target(true, "box.local", "Dev", 2222));
        assert!(!sessions[1].matches_target(true, "[box.local]", "Dev", 22));
        assert!(sessions[2].matches_target(true, "[2001:DB8::1]", "Dev", 22));
        assert!(!sessions[2].matches_target(true, "[2001:db8::2]", "Dev", 22));
        assert!(!sessions[0].same_jump(&sessions[0]));
    }

    #[test]
    fn unsaved_jump_pins_process_and_exact_destination() {
        let selected = list(vec![row(1)]).unwrap().remove(0);
        let mut fresh = selected.clone();
        fresh.clients = 0;
        fresh.rows = 48;
        fresh.last_activity += 1;
        assert!(selected.same_jump(&fresh));
        for (key, value) in [
            ("id", json!("b".repeat(32))),
            ("pid", json!(102)),
            ("user", json!("dev")),
            ("host", json!("box.local")),
            ("port", json!(2222)),
        ] {
            let mut changed = row(1);
            changed[key] = value;
            assert!(!selected.same_jump(&list(vec![changed]).unwrap()[0]));
        }
    }
}
