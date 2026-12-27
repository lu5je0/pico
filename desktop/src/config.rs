use crate::{
    keys,
    transport::{Relay, SshHost, Target},
};
use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const FONT: &str = "JetBrainsMonoNL Nerd Font Mono";
pub const DEFAULT_PT: f32 = 12.5;

#[derive(Clone, Debug, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub font_size: f32,
    pub padding: f32,
    pub border: bool,
    pub servers: Vec<Profile>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_PT,
            padding: 0.,
            border: true,
            servers: Vec::new(),
        }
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
pub fn state_path() -> PathBuf {
    root_for("XDG_STATE_HOME", ".local/state").join("sessions.json")
}

fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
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

pub fn shortcuts() -> Result<String> {
    let text = read_or(&directory().join("keys.conf"), "")?;
    keys::validate(&text).map_err(anyhow::Error::msg)?;
    Ok(text)
}
pub fn save_keys(text: &str) -> Result<()> {
    keys::validate(text).map_err(anyhow::Error::msg)?;
    atomic(&directory().join("keys.conf"), text.as_bytes())
}

pub fn same_host(a: &SshHost, b: &SshHost) -> bool {
    a.host == b.host && a.user == b.user && a.identity == b.identity && a.port == b.port
}
impl Settings {
    pub fn load() -> Result<Self> {
        let path = directory().join("settings.json");
        let mut cfg: Self = serde_json::from_str(&read_or(&path, "{}")?)
            .with_context(|| format!("读取 {} 失败", path.display()))?;
        let hosts = servers_path();
        if hosts.try_exists()? {
            cfg.servers = serde_json::from_str(&fs::read_to_string(&hosts)?)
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
        if !(6.0..=40.0).contains(&self.font_size) || !(0.0..=32.0).contains(&self.padding) {
            bail!("字号或边距超过范围")
        }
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
    pub fn save(&self) -> Result<()> {
        self.check()?;
        let dir = directory();
        let mut general = serde_json::to_value(self)?;
        general.as_object_mut().unwrap().remove("servers");
        let settings = serde_json::to_vec_pretty(&general)?;
        let hosts = serde_json::to_vec_pretty(&self.servers)?;
        let path = dir.join("settings.json");
        if fs::read(&path).ok().as_ref() != Some(&settings) {
            atomic(&path, &settings)?;
        }
        atomic(&servers_path(), &hosts)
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
    pub fn handles(&self) -> Vec<Handle> {
        let path = state_path();
        let mut handles: Vec<Handle> = read_or(&path, "[]")
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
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
        handles
    }
    pub fn remember(
        &self,
        id: &str,
        address: &SshHost,
        jump: &Option<SshHost>,
        token: &str,
    ) -> Result<()> {
        let mut all = self.handles();
        if all.iter().any(|h| h.id == token) {
            return Ok(());
        }
        all.push(Handle {
            profile: id.into(),
            address: address.clone(),
            gateway: jump.clone(),
            id: token.into(),
        });
        atomic(&state_path(), &serde_json::to_vec(&all)?)
    }
    pub fn forget(&self, token: &str) -> Result<()> {
        let mut all = self.handles();
        all.retain(|h| h.id != token);
        atomic(&state_path(), &serde_json::to_vec(&all)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        config.servers.push(server("bad", Some("app")));
        assert!(config.check().is_err());
    }
    #[test]
    fn defaults_and_roundtrip() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.font_size, 12.5);
        assert_eq!(s.padding, 0.);
        let mut s = s;
        s.servers.push(server("one", None));
        let j = serde_json::to_string(&s).unwrap();
        assert!(!j.contains("password"));
        serde_json::from_str::<Settings>(&j)
            .unwrap()
            .check()
            .unwrap();
    }
}
