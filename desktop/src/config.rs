use crate::transport::{Relay, SshHost, Target};
use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

mod migration;
mod rules;
pub use rules::Preferences;

pub const FONT: &str = "JetBrainsMonoNL Nerd Font Mono";
pub const DEFAULT_PT: f32 = if cfg!(target_os = "macos") { 14. } else { 12.5 };

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub address: SshHost,
    #[serde(default)]
    pub jump: Option<String>,
    #[serde(default = "yes")]
    pub persistent: bool,
}
fn yes() -> bool {
    true
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Insets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}
impl Insets {
    fn valid(self) -> bool {
        [self.top, self.right, self.bottom, self.left]
            .into_iter()
            .all(|v| (0.0..=160.0).contains(&v))
    }
}

// Window layout is machine state. It does not participate in display rules
// or require write access to a shared (possibly symlinked) config.toml.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TabState {
    pub vertical_tabs: bool,
    pub custom_tab_groups: bool,
    pub sidebar_columns: u16,
}
impl Default for TabState {
    fn default() -> Self {
        Self {
            vertical_tabs: false,
            custom_tab_groups: false,
            sidebar_columns: 22,
        }
    }
}
impl TabState {
    fn check(&self) -> Result<()> {
        anyhow::ensure!(
            (12..=64).contains(&self.sidebar_columns),
            "侧栏宽度必须在 12 到 64 列之间"
        );
        Ok(())
    }
    fn load(path: &Path, legacy: Option<Self>) -> Result<Self> {
        if path.try_exists()? {
            let state: Self = serde_json::from_slice(&fs::read(path)?)
                .with_context(|| format!("读取 {} 失败", path.display()))?;
            state.check()?;
            return Ok(state);
        }
        if let Some(state) = legacy {
            state.save(path)?;
            return Ok(state);
        }
        Ok(Self::default())
    }
    fn save(&self, path: &Path) -> Result<()> {
        self.check()?;
        atomic(path, &serde_json::to_vec_pretty(self)?)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub tabs: TabState,
    prefs: Preferences,
    pub(crate) layout: std::sync::Arc<rules::Rules>,
    builtin: Option<bool>,
    pub servers: Vec<Profile>,
}
impl std::ops::Deref for Settings {
    type Target = Preferences;
    fn deref(&self) -> &Preferences {
        &self.prefs
    }
}
impl std::ops::DerefMut for Settings {
    fn deref_mut(&mut self) -> &mut Preferences {
        &mut self.prefs
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Handle {
    pub profile: String,
    pub id: String,
    pub address: SshHost,
    pub gateway: Option<SshHost>,
}

// Desktop preferences are portable. Server addresses and keyring references
// stay in the private data directory; reconnect handles are disposable state.
fn xdg_base(value: Option<std::ffi::OsString>, fallback: &str) -> PathBuf {
    value
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("HOME").expect("需要 HOME 或 XDG 目录")).join(fallback)
        })
        .join("pico")
}
fn root_for(key: &str, fallback: &str) -> PathBuf {
    // A single isolated root is useful for UI tests and portable launches.
    if let Some(path) = env::var_os("PICO_CONFIG_DIR")
        .or_else(|| env::var_os("PAWSSH_CONFIG_DIR"))
        .filter(|v| !v.is_empty())
    {
        return path.into();
    }
    xdg_base(env::var_os(key), fallback)
}
pub fn directory() -> PathBuf {
    root_for("XDG_CONFIG_HOME", ".config")
}
pub fn servers_path() -> PathBuf {
    root_for("XDG_DATA_HOME", ".local/share").join("servers.json")
}
pub fn tab_state_path() -> PathBuf {
    root_for("XDG_STATE_HOME", ".local/state").join("tabs.json")
}
pub fn window_state_path() -> PathBuf {
    root_for("XDG_STATE_HOME", ".local/state").join("window.json")
}
pub fn state_path() -> PathBuf {
    root_for("XDG_STATE_HOME", ".local/state").join("sessions.json")
}

pub(crate) fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("无效配置路径")?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap().to_string_lossy(),
        std::process::id()
    ));
    let mut opts = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.write(true).create_new(true).open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn read_or(path: &Path, fallback: &str) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(fallback.to_owned()),
        Err(e) => Err(e.into()),
    }
}

pub fn same_host(a: &SshHost, b: &SshHost) -> bool {
    a.host == b.host && a.user == b.user && a.identity == b.identity && a.port == b.port
}
impl Settings {
    pub fn load() -> Result<Self> {
        Self::load_from(&directory(), &servers_path(), &tab_state_path())
    }
    fn load_from(dir: &Path, hosts: &Path, tabs: &Path) -> Result<Self> {
        let layout = rules::Rules::load(dir)?;
        let mut cfg = Self {
            tabs: TabState::load(tabs, layout.legacy_tabs)?,
            prefs: layout.resolve(None),
            layout,
            ..Self::default()
        };
        if hosts.try_exists()? {
            cfg.servers = serde_json::from_str(&fs::read_to_string(hosts)?)
                .with_context(|| format!("读取 {} 失败", hosts.display()))?;
        }
        cfg.check()?;
        Ok(cfg)
    }
    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.servers.iter().find(|s| s.id == id)
    }
    pub fn via(&self, p: &Profile) -> Option<&Profile> {
        p.jump.as_deref().and_then(|id| self.profile(id))
    }
    pub fn check(&self) -> Result<()> {
        self.prefs.check()?;
        for (i, p) in self.servers.iter().enumerate() {
            if p.id.is_empty() || p.name.trim().is_empty() || p.name.chars().any(char::is_control) {
                bail!("请填写有效名称")
            }
            if self.servers[..i]
                .iter()
                .any(|s| s.id == p.id || s.name == p.name)
            {
                bail!("服务器名称或 ID 重复")
            }
            let h = &p.address;
            crate::transport::validate(h, self.via(p).map(|v| &v.address), &Relay::Off)?;
            if h.host.is_empty()
                || h.host.starts_with('-')
                || h.user.starts_with('-')
                || h.host
                    .chars()
                    .chain(h.user.chars())
                    .any(|c| c.is_whitespace() || c.is_control() || "/@\\?#".contains(c))
                || h.identity.chars().any(char::is_control)
            {
                bail!("请检查主机、用户名和私钥路径")
            }
            if p.jump.is_some()
                && !self
                    .via(p)
                    .is_some_and(|via| via.id != p.id && via.jump.is_none())
            {
                bail!("跳板机必须是另一台直连服务器")
            }
        }
        Ok(())
    }
    pub fn save_servers(&self) -> Result<()> {
        self.check()?;
        atomic(&servers_path(), &serde_json::to_vec_pretty(&self.servers)?)
    }
    pub fn save_tab_state(&self) -> Result<()> {
        self.tabs.save(&tab_state_path())
    }
    pub fn save_preferences(&mut self) -> Result<()> {
        self.layout = self.layout.save(&directory(), self.builtin, &self.prefs)?;
        Ok(())
    }
    pub fn select_display(&mut self, w: &gpui::Window) -> bool {
        let builtin = if self.layout.uses_screen {
            w.display_is_builtin()
        } else {
            None
        };
        self.builtin = builtin;
        let next = self.layout.resolve(builtin);
        std::mem::replace(&mut self.prefs, next) != self.prefs
    }
    pub fn target(&self, p: &Profile, policy: Relay) -> Result<Target> {
        let jump = match p.jump.as_ref() {
            Some(id) => Some(self.profile(id).context("找不到跳板机")?.address.clone()),
            None => None,
        };
        Ok(Target::Ssh {
            host: p.address.clone(),
            jump,
            relay: policy,
        })
    }
    pub fn matches_target(&self, p: &Profile, target: &Target) -> bool {
        let Target::Ssh { host, jump, .. } = target else {
            return false;
        };
        same_host(&p.address, host)
            && match (self.via(p), jump) {
                (None, None) => p.jump.is_none(),
                (Some(g), Some(saved)) => same_host(&g.address, saved),
                _ => false,
            }
    }

    pub fn handles(&self) -> Result<Vec<Handle>> {
        let mut handles = read_handles(&state_path())?;
        handles.retain(|h| {
            h.id.len() == 32
                && h.id.bytes().all(|x| x.is_ascii_hexdigit())
                && self.profile(&h.profile).is_some_and(|p| {
                    same_host(&p.address, &h.address)
                        && match (self.via(p), h.gateway.as_ref()) {
                            (None, None) => true,
                            (Some(g), Some(saved)) => same_host(&g.address, saved),
                            _ => false,
                        }
                })
        });
        Ok(handles)
    }
}

fn read_handles(path: &Path) -> Result<Vec<Handle>> {
    let data =
        read_or(path, "[]").with_context(|| format!("读取会话记录失败 · {}", path.display()))?;
    serde_json::from_str(&data).with_context(|| format!("解析会话记录失败 · {}", path.display()))
}

// Filtering belongs to the menu. Keep other profiles' records when writing.
pub fn remember(
    profile: &str,
    address: &SshHost,
    gateway: &Option<SshHost>,
    token: &str,
) -> Result<()> {
    save_handle(
        &state_path(),
        Handle {
            profile: profile.into(),
            address: address.clone(),
            gateway: gateway.clone(),
            id: token.into(),
        },
    )
}

fn save_handle(path: &Path, handle: Handle) -> Result<()> {
    let mut all = read_handles(path)?;
    if let Some(old) = all
        .iter_mut()
        .find(|h| h.profile == handle.profile && h.id == handle.id)
    {
        if *old == handle {
            return Ok(());
        }
        *old = handle;
    } else {
        all.push(handle);
    }
    atomic(path, &serde_json::to_vec(&all)?)
}

// A window may already have released its Settings when the last pane exits.
// Delete only the requested handle, preserving records for other windows.
pub fn forget(profile: &str, token: &str) -> Result<()> {
    let path = state_path();
    let mut all = read_handles(&path)?;
    let count = all.len();
    all.retain(|h| h.profile != profile || h.id != token);
    if count == all.len() {
        return Ok(());
    }
    atomic(&path, &serde_json::to_vec(&all)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_writes_preserve_other_profiles_and_reject_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        let make = |profile: &str| Handle {
            profile: profile.into(),
            address: SshHost::default(),
            gateway: None,
            id: "a".repeat(32),
        };
        assert!(read_handles(&path).unwrap().is_empty());
        assert!(read_handles(dir.path()).is_err());
        for profile in ["a", "b", "a"] {
            save_handle(&path, make(profile)).unwrap();
        }
        assert_eq!(read_handles(&path).unwrap(), [make("a"), make("b")]);
        for bad in [b"[".as_slice(), &[0xff]] {
            fs::write(&path, bad).unwrap();
            assert!(save_handle(&path, make("c")).is_err());
            assert_eq!(fs::read(&path).unwrap(), bad);
        }
    }

    fn server(s: &str, via: Option<&str>) -> Profile {
        Profile {
            id: s.into(),
            name: s.into(),
            address: SshHost {
                host: s.into(),
                ..Default::default()
            },
            jump: via.map(str::to_owned),
            persistent: false,
        }
    }
    #[test]
    fn xdg_directories_are_distinct_and_absolute() {
        assert_eq!(
            xdg_base(Some("/custom".into()), ".config"),
            PathBuf::from("/custom/pico")
        );
        assert_eq!(
            xdg_base(Some("relative".into()), ".config"),
            xdg_base(None, ".config")
        );
        assert_ne!(
            xdg_base(None, ".local/share"),
            xdg_base(None, ".local/state")
        );
    }
    #[test]
    fn routing() {
        let mut config = Settings::default();
        config.servers.push(server("gw", None));
        config.servers.push(server("app", Some("gw")));
        config.check().unwrap();
        let Target::Ssh { jump, .. } = config.target(&config.servers[1], Relay::Off).unwrap()
        else {
            panic!()
        };
        assert_eq!(jump.unwrap().host, "gw");
        let old = config.target(&config.servers[1], Relay::Off).unwrap();
        assert!(config.matches_target(&config.servers[1], &old));
        config.servers[0].address.host = "another".into();
        assert!(!config.matches_target(&config.servers[1], &old));
        config.servers.push(server("bad", Some("app")));
        assert!(config.check().is_err());
    }
}
