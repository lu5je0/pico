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
pub const DEFAULT_PT: f32 = if cfg!(target_os = "macos") { 14. } else { 12.5 };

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
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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
    fn parse(value: &str) -> Option<Self> {
        let mut parts = value.split_whitespace();
        let mut number = || parts.next()?.parse::<f32>().ok();
        let area = Self {
            top: number()?,
            right: number()?,
            bottom: number()?,
            left: number()?,
        };
        (parts.next().is_none() && area.valid()).then_some(area)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub font_size: f32,
    // A save triggered by a server edit must not copy this machine's
    // local overrides into shared preferences or rewrite a newer local file.
    #[serde(skip)]
    local: Local,
    pub safe_area: Insets,
    pub step_resize: bool,
    pub vsync: bool,
    pub local_persistence: bool,
    pub padding: f32,
    pub border: bool,
    pub servers: Vec<Profile>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_PT,
            local: Local::default(),
            safe_area: Insets::default(),
            step_resize: true,
            vsync: cfg!(target_os = "macos")
                && env::var_os("PICO_METAL_VSYNC").as_deref() == Some(std::ffi::OsStr::new("1")),
            local_persistence: true,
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

// Kitty's local.conf uses whitespace-separated settings. Keep the byte range
// of the last active value so even CRLF, inline comments and spacing survive.
fn local_range(text: &str, key: &str) -> Option<std::ops::Range<usize>> {
    let mut offset = 0;
    let mut found = None;
    for line in text.split_inclusive('\n') {
        let setting = line
            .split_once('#')
            .map_or(line, |(before, _)| before)
            .trim_end();
        if setting.split_whitespace().next() == Some(key) {
            let value = setting.trim_start()[key.len()..].trim_start();
            let end = offset + setting.len();
            found = Some(end - value.len()..end);
        }
        offset += line.len();
    }
    found
}

#[derive(Clone, Debug, Default)]
struct Local {
    font_size: Option<f32>,
    safe_area: Option<Insets>,
    step_resize: Option<bool>,
    vsync: Option<bool>,
}
impl Local {
    fn parse(text: &str) -> Result<Self> {
        let value = |key: &str| local_range(text, key).map(|range| &text[range]);
        let switch = |key: &str| {
            value(key)
                .map(|v| match v {
                    "yes" => Ok(true),
                    "no" => Ok(false),
                    _ => bail!("local.conf 中 {key} 应为 yes 或 no"),
                })
                .transpose()
        };
        Ok(Self {
            font_size: value("font_size")
                .map(|v| {
                    v.parse::<f32>()
                        .ok()
                        .filter(|pt| (6.0..=40.0).contains(pt))
                        .context("local.conf 中 font_size 应为 6 到 40")
                })
                .transpose()?,
            safe_area: value("safe_area")
                .map(|v| {
                    Insets::parse(v).context(
                        "local.conf 中 safe_area 需要上、右、下、左四个 0 到 160 之间的数值",
                    )
                })
                .transpose()?,
            step_resize: switch("step_resize")?,
            vsync: switch("vsync")?,
        })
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
        Self::load_from(&directory(), &servers_path())
    }
    fn load_from(dir: &Path, hosts: &Path) -> Result<Self> {
        let path = dir.join("settings.json");
        let mut cfg: Self = serde_json::from_str(&read_or(&path, "{}")?)
            .with_context(|| format!("读取 {} 失败", path.display()))?;
        cfg.local = Local::parse(&read_or(&dir.join("local.conf"), "")?)?;
        cfg.font_size = cfg.local.font_size.unwrap_or(cfg.font_size);
        cfg.safe_area = cfg.local.safe_area.unwrap_or(cfg.safe_area);
        cfg.step_resize = cfg.local.step_resize.unwrap_or(cfg.step_resize);
        cfg.vsync = cfg.local.vsync.unwrap_or(cfg.vsync);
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
        if !(6.0..=40.0).contains(&self.font_size) || !(0.0..=32.0).contains(&self.padding) {
            bail!("字号或边距超过范围")
        }
        if !self.safe_area.valid() {
            bail!("每边安全区必须在 0 到 160 之间")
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
        self.save_to(&directory(), &servers_path())
    }
    fn save_to(&self, dir: &Path, hosts: &Path) -> Result<()> {
        self.check()?;
        let path = dir.join("settings.json");
        let mut general: serde_json::Value = serde_json::from_str(&read_or(&path, "{}")?)?;
        let shared: Self = serde_json::from_value(general.clone())?;
        let prefs = general.as_object_mut().context("外观配置必须是对象")?;
        let mut changed = prefs.remove("servers").is_some();
        let local = dir.join("local.conf");
        let mut text = read_or(&local, "")?;
        let current = Local::parse(&text)?;
        let mut edited = false;
        let mut update = |key: &str, unchanged: bool, value: String| -> Result<()> {
            if !unchanged {
                bail!("本地 {key} 已修改，请重新加载后再试")
            }
            let range = local_range(&text, key).context("本地配置项已删除")?;
            text.replace_range(range, &value);
            edited = true;
            Ok(())
        };

        if let Some(old) = self.local.font_size {
            if old != self.font_size {
                update(
                    "font_size",
                    current.font_size == Some(old),
                    self.font_size.to_string(),
                )?;
            }
        } else if self.font_size != shared.font_size {
            prefs.insert("font_size".into(), self.font_size.into());
            changed = true;
        }
        if let Some(old) = self.local.safe_area {
            if old != self.safe_area {
                let Insets {
                    top,
                    right,
                    bottom,
                    left,
                } = self.safe_area;
                update(
                    "safe_area",
                    current.safe_area == Some(old),
                    format!("{top} {right} {bottom} {left}"),
                )?;
            }
        } else if self.safe_area != shared.safe_area {
            prefs.insert("safe_area".into(), serde_json::to_value(self.safe_area)?);
            changed = true;
        }
        for (key, original, disk, value, common) in [
            (
                "step_resize",
                self.local.step_resize,
                current.step_resize,
                self.step_resize,
                shared.step_resize,
            ),
            (
                "vsync",
                self.local.vsync,
                current.vsync,
                self.vsync,
                shared.vsync,
            ),
        ] {
            if let Some(old) = original {
                if old != value {
                    update(
                        key,
                        disk == Some(old),
                        if value { "yes" } else { "no" }.into(),
                    )?;
                }
            } else if value != common {
                prefs.insert(key.into(), value.into());
                changed = true;
            }
        }
        if self.local_persistence != shared.local_persistence {
            prefs.insert("local_persistence".into(), self.local_persistence.into());
            changed = true;
        }
        if self.padding != shared.padding || self.border != shared.border {
            prefs.insert("padding".into(), self.padding.into());
            prefs.insert("border".into(), self.border.into());
            changed = true;
        }
        if edited {
            atomic(&local, text.as_bytes())?;
        }
        if changed {
            atomic(&path, &serde_json::to_vec_pretty(&general)?)?;
        }
        atomic(hosts, &serde_json::to_vec_pretty(&self.servers)?)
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
        if all.iter().any(|h| h.profile == id && h.id == token) {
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
    pub fn forget(&self, profile: &str, token: &str) -> Result<()> {
        let mut all = self.handles();
        all.retain(|h| h.profile != profile || h.id != token);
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
        let old = config.target(&config.servers[1], Relay::Off).unwrap();
        assert!(config.matches_target(&config.servers[1], &old));
        config.servers[0].address.host = "another".into();
        assert!(!config.matches_target(&config.servers[1], &old));
        config.servers.push(server("bad", Some("app")));
        assert!(config.check().is_err());
    }
    #[test]
    fn local_font_round_trip_preserves_shared_preferences_and_comments() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let hosts = dir.join("data/servers.json");
        let shared = dir.join("settings.json");
        let local = dir.join("local.conf");
        let json = r#"{"font_size":12.5,"padding":1.0,"other":true}"#;
        let text = "# 本机\r\nfont_size 13\r\n  font_size\t14.5  # retina\r\nother 1";
        fs::write(&shared, json)?;
        fs::write(&local, text)?;
        let mut cfg = Settings::load_from(dir, &hosts)?;
        assert_eq!(cfg.font_size, 14.5);
        cfg.font_size = 15.;
        cfg.save_to(dir, &hosts)?;
        assert_eq!(fs::read_to_string(&shared)?, json);
        assert_eq!(fs::read_to_string(&local)?, text.replace("14.5", "15"));
        let mut reloaded = Settings::load_from(dir, &hosts)?;
        assert_eq!(reloaded.font_size, 15.);
        reloaded.padding = 2.;
        reloaded.save_to(dir, &hosts)?;
        let shared: serde_json::Value = serde_json::from_str(&fs::read_to_string(shared)?)?;
        assert_eq!(shared["font_size"], 12.5);
        assert_eq!(shared["padding"], 2.);
        assert_eq!(shared["other"], true);
        fs::remove_file(local)?;
        assert_eq!(Settings::load_from(dir, &hosts)?.font_size, 12.5);
        Ok(())
    }
    #[test]
    fn local_only_font_does_not_create_shared_config() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let hosts = dir.join("servers.json");
        let local = dir.join("local.conf");
        fs::write(&local, "font_size 14.5\n")?;
        let mut cfg = Settings::load_from(dir, &hosts)?;
        cfg.servers.push(server("one", None));
        fs::write(&local, "font_size 16\n")?;
        cfg.save_to(dir, &hosts)?;
        assert!(!dir.join("settings.json").exists());
        assert_eq!(Settings::load_from(dir, &hosts)?.font_size, 16.);
        cfg.font_size = 14.;
        assert!(cfg.save_to(dir, &hosts).is_err());
        assert_eq!(fs::read_to_string(local)?, "font_size 16\n");
        Ok(())
    }
    #[test]
    fn local_font_validation_and_absent_override() -> Result<()> {
        for value in ["", "-1", "NaN", "inf", "41", "14junk"] {
            assert!(Local::parse(&format!("font_size {value}")).is_err());
        }
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let hosts = dir.join("servers.json");
        let local = dir.join("local.conf");
        let text = "  # font_size 14\nfont_size_extra 19\n";
        fs::write(&local, text)?;
        let mut cfg = Settings::load_from(dir, &hosts)?;
        assert_eq!(cfg.font_size, DEFAULT_PT);
        cfg.font_size = 16.5;
        cfg.save_to(dir, &hosts)?;
        assert_eq!(fs::read_to_string(local)?, text);
        assert_eq!(Settings::load_from(dir, &hosts)?.font_size, 16.5);
        Ok(())
    }
    #[test]
    fn local_layout_edits_stay_local_and_validate_all_four_sides() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let hosts = dir.join("servers.json");
        let local = dir.join("local.conf");
        let path = dir.join("settings.json");
        let json = r#"{"safe_area":{"right":3},"step_resize":false}"#;
        fs::write(&path, json)?;
        fs::write(&local, "safe_area 1 2 3 4  # edges\nstep_resize yes\n")?;
        let mut cfg = Settings::load_from(dir, &hosts)?;
        assert_eq!(
            cfg.safe_area,
            Insets {
                top: 1.,
                right: 2.,
                bottom: 3.,
                left: 4.
            }
        );
        assert!(cfg.step_resize);
        cfg.safe_area.left = 160.;
        cfg.safe_area.top = 0.;
        cfg.step_resize = false;
        cfg.save_to(dir, &hosts)?;
        assert_eq!(fs::read_to_string(&path)?, json);
        assert_eq!(
            fs::read_to_string(&local)?,
            "safe_area 0 2 3 160  # edges\nstep_resize no\n"
        );
        let restored = Settings::load_from(dir, &hosts)?;
        assert_eq!(restored.safe_area, cfg.safe_area);
        assert!(!restored.step_resize);
        for invalid in [
            "safe_area 1 2 3",
            "safe_area 0 1 2 3 4",
            "safe_area 0 0 -1 2",
            "safe_area NaN 0 0 0",
            "safe_area 0 161 0 0",
            "step_resize maybe",
        ] {
            assert!(Local::parse(invalid).is_err());
        }
        Ok(())
    }
    #[test]
    fn shared_layout_roundtrip_with_only_font_overridden() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let hosts = dir.join("servers.json");
        fs::write(dir.join("local.conf"), "font_size 14.5\n")?;
        let mut cfg = Settings::load_from(dir, &hosts)?;
        assert_eq!(cfg.safe_area, Insets::default());
        assert!(cfg.step_resize);
        cfg.safe_area.bottom = 2.5;
        cfg.step_resize = false;
        cfg.save_to(dir, &hosts)?;
        let restored = Settings::load_from(dir, &hosts)?;
        assert_eq!(restored.safe_area, cfg.safe_area);
        assert!(!restored.step_resize);
        let shared: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.join("settings.json"))?)?;
        assert_eq!(shared["safe_area"]["bottom"], 2.5);
        assert!(shared.get("font_size").is_none());
        cfg.safe_area.right = f32::NAN;
        assert!(cfg.save_to(dir, &hosts).is_err());
        Ok(())
    }
    #[test]
    fn vsync_persists_and_respects_local_overrides() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let hosts = dir.join("servers.json");
        let path = dir.join("settings.json");
        fs::write(&path, r#"{"vsync":false,"other":42}"#)?;
        let mut cfg = Settings::load_from(dir, &hosts)?;
        assert!(!cfg.vsync);
        cfg.vsync = true;
        cfg.save_to(dir, &hosts)?;
        assert!(Settings::load_from(dir, &hosts)?.vsync);
        let shared = fs::read(&path)?;
        let local = dir.join("local.conf");
        fs::write(&local, "vsync no # display\n")?;
        let mut cfg = Settings::load_from(dir, &hosts)?;
        assert!(!cfg.vsync);
        cfg.vsync = true;
        cfg.save_to(dir, &hosts)?;
        assert_eq!(fs::read_to_string(&local)?, "vsync yes # display\n");
        assert_eq!(fs::read(&path)?, shared);
        fs::write(local, "vsync invalid\n")?;
        assert!(Settings::load_from(dir, &hosts).is_err());
        Ok(())
    }
    #[test]
    fn local_persistence_defaults_on_and_roundtrips() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let hosts = dir.join("servers.json");
        fs::write(dir.join("settings.json"), r#"{"padding":3}"#)?;
        let mut cfg = Settings::load_from(dir, &hosts)?;
        assert!(cfg.local_persistence);
        for enabled in [false, true] {
            cfg.local_persistence = enabled;
            cfg.save_to(dir, &hosts)?;
            cfg = Settings::load_from(dir, &hosts)?;
            assert_eq!(cfg.local_persistence, enabled);
            assert_eq!(cfg.padding, 3.);
        }
        Ok(())
    }
    #[test]
    fn defaults_and_roundtrip() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.font_size, DEFAULT_PT);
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
