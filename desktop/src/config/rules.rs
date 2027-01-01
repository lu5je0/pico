//! Resolve preferences per window. Keep the source so a menu edit can update
//! just the winning key without serializing resolved values into the defaults.
use super::{DEFAULT_PT, Insets, TabState, atomic, read_or};
use crate::keys::KeyMap;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    env,
    path::{Path, PathBuf},
    sync::Arc,
};
use toml_edit::{DocumentMut, Item, Table, Value};

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub font_size: f32,
    pub fallback_font: Option<String>,
    pub tab_font_size: f32,
    pub safe_area: Insets,
    pub remember_window: bool,
    pub step_resize: bool,
    pub split_animation: bool,
    pub vsync: bool,
    pub local_persistence: bool,
    pub padding: f32,
    pub mouse_hide_wait: f64,
    pub copy_on_select: bool,
    pub adaptive_background: bool,
    pub border: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_PT,
            fallback_font: None,
            tab_font_size: if cfg!(target_os = "macos") { 12. } else { 14. },
            safe_area: Insets::default(),
            remember_window: true,
            step_resize: true,
            split_animation: true,
            vsync: cfg!(target_os = "macos")
                && env::var_os("PICO_METAL_VSYNC").as_deref() == Some(std::ffi::OsStr::new("1")),
            local_persistence: true,
            padding: 0.,
            mouse_hide_wait: 3.,
            copy_on_select: false,
            adaptive_background: true,
            border: true,
        }
    }
}
impl Preferences {
    pub fn pane_insets(&self, dividers: gpui::Edges<bool>) -> gpui::Edges<pico_raster::grid::Edge> {
        let edge = |safe, divider| pico_raster::grid::Edge::new(self.padding, safe, divider);
        gpui::Edges {
            top: edge(self.safe_area.top, dividers.top),
            right: edge(self.safe_area.right, dividers.right),
            bottom: edge(self.safe_area.bottom, dividers.bottom),
            left: edge(self.safe_area.left, dividers.left),
        }
    }

    pub fn window_insets(&self) -> gpui::Edges<f32> {
        self.pane_insets(Default::default()).map(|e| e.inset)
    }

    pub fn check(&self) -> Result<()> {
        ensure!(
            (6.0..=40.0).contains(&self.font_size) && (0.0..=32.0).contains(&self.padding),
            "字号或边距超过范围"
        );
        ensure!(
            (9.0..=18.0).contains(&self.tab_font_size),
            "标签字号必须在 9 到 18 之间"
        );
        if let Some(name) = &self.fallback_font {
            ensure!(
                !name.is_empty() && name.trim() == name && !name.contains(char::is_control),
                "fallback_font 请填写字体家族名"
            );
        }
        ensure!(self.safe_area.valid(), "每边安全区必须在 0 到 160 之间");
        ensure!(
            self.mouse_hide_wait.is_finite()
                && std::time::Duration::try_from_secs_f64(self.mouse_hide_wait.max(0.))
                    .is_ok_and(|wait| std::time::Instant::now().checked_add(wait).is_some()),
            "mouse_hide_wait 必须是有效的秒数"
        );
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Selector {
    One(String),
    Many(Vec<String>),
}
impl Selector {
    fn values(&self) -> &[String] {
        match self {
            Self::One(s) => std::slice::from_ref(s),
            Self::Many(v) => v,
        }
    }
    fn matches(&self, name: &str) -> bool {
        self.values().iter().any(|s| s.eq_ignore_ascii_case(name))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct When {
    os: Option<Selector>,
    host: Option<Selector>,
    screen: Option<Selector>,
}
impl When {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.os.is_some() || self.host.is_some() || self.screen.is_some(),
            "when 不能为空"
        );
        for (name, field, allowed) in [
            ("os", &self.os, &["macos", "linux"][..]),
            ("host", &self.host, &[][..]),
            ("screen", &self.screen, &["main", "external"][..]),
        ] {
            if let Some(field) = field {
                ensure!(!field.values().is_empty(), "{name} 不能为空数组");
                for s in field.values() {
                    ensure!(
                        !s.trim().is_empty()
                            && (allowed.is_empty() || allowed.contains(&s.as_str())),
                        "无效的 {name} 条件 {s}"
                    );
                }
            }
        }
        Ok(())
    }
    fn matches(&self, host: &str, os: &str, screen: Option<&str>) -> bool {
        self.host.as_ref().is_none_or(|m| m.matches(host))
            && self.os.as_ref().is_none_or(|m| m.matches(os))
            && self
                .screen
                .as_ref()
                .is_none_or(|m| screen.is_some_and(|s| m.matches(s)))
    }
}

pub(super) fn hostname() -> Result<String> {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most buf.len() bytes.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let n = buf
        .iter()
        .position(|&c| c == 0 || c == b'.')
        .context("主机名过长")?;
    ensure!(n > 0, "主机名为空");
    Ok(std::str::from_utf8(&buf[..n])?.to_owned())
}

#[derive(Default, Debug)]
pub(crate) struct Rules {
    source: String,
    pub keys: KeyMap,
    pub(super) legacy_tabs: Option<TabState>,
    // No output reported, built-in panel, external display.
    resolved: [Preferences; 3],
    // Original array indices, in priority order.
    matching: [Vec<usize>; 3],
    pub uses_screen: bool,
}
fn index(builtin: Option<bool>) -> usize {
    match builtin {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    }
}
fn decode<T: serde::de::DeserializeOwned>(table: Table) -> Result<T> {
    let mut doc = DocumentMut::new();
    *doc.as_table_mut() = table;
    Ok(toml_edit::de::from_document(doc)?)
}
// Pre-release builds wrote these keys to TOML. Read them only to seed
// missing machine state. Never edit the user's dotfiles during migration.
fn preferences(mut table: Table) -> Result<(Preferences, Option<TabState>)> {
    let mut legacy = Table::new();
    for key in ["vertical_tabs", "custom_tab_groups", "sidebar_columns"] {
        if let Some(value) = table.remove(key) {
            legacy.insert(key, value);
        }
    }
    let prefs: Preferences = decode(table)?;
    prefs.check()?;
    let tabs = if legacy.is_empty() {
        None
    } else {
        let state: TabState = decode(legacy)?;
        state.check()?;
        Some(state)
    };
    Ok((prefs, tabs))
}

// Atomic rename must replace the actual dotfile, not its link in the config
// directory. A dangling link isn't a request to import legacy settings.
fn config_path(dir: &Path) -> Result<PathBuf> {
    let path = dir.join("config.toml");
    if path.is_symlink() {
        return path
            .canonicalize()
            .with_context(|| format!("无法解析配置文件链接 {}", path.display()));
    }
    Ok(path)
}

impl Rules {
    pub fn load(dir: &Path) -> Result<Arc<Self>> {
        let path = config_path(dir)?;
        let host = hostname()?;
        if !path.try_exists()?
            && (dir.join("settings.json").try_exists()? || dir.join("local.conf").try_exists()?)
        {
            let text = super::migration::convert(dir, &host)?;
            let rules = Self::parse(text, &host, env::consts::OS)?;
            atomic(&path, rules.source.as_bytes())?;
            return Ok(Arc::new(rules));
        }
        Self::parse(read_or(&path, "")?, &host, env::consts::OS)
            .map(Arc::new)
            .with_context(|| format!("读取 {}", path.display()))
    }

    fn parse(source: String, host: &str, os: &str) -> Result<Self> {
        let mut doc = source.parse::<DocumentMut>()?;
        let mut out = Self {
            source,
            keys: KeyMap::from_table(doc.remove("keys").as_ref())?,
            legacy_tabs: None,
            matching: Default::default(),
            resolved: Default::default(),
            uses_screen: false,
        };
        let mut tables = [Table::new(), Table::new(), Table::new()];
        if let Some(item) = doc.remove("rules") {
            let rows = item.as_array_of_tables().context("规则请使用 [[rules]]")?;
            for (i, row) in rows.iter().enumerate() {
                #[derive(Deserialize)]
                struct Condition {
                    when: When,
                }
                let mut values = row.clone();
                let mut condition = Table::new();
                condition.insert(
                    "when",
                    values
                        .remove("when")
                        .with_context(|| format!("规则 {} 缺少 when", i + 1))?,
                );
                let when = decode::<Condition>(condition)?.when;
                when.validate().with_context(|| format!("规则 {}", i + 1))?;
                // Wayland reports the screen only after creating the window.
                ensure!(
                    when.screen.is_none() || !values.contains_key("remember_window"),
                    "规则 {} 的 remember_window 在打开窗口前生效，请使用全局、host 或 os 条件",
                    i + 1
                );
                ensure!(!values.is_empty(), "规则 {} 没有配置项", i + 1);
                // Reject invalid rules on other machines too.
                preferences(values.clone())?;
                for (n, screen) in [None, Some("main"), Some("external")]
                    .into_iter()
                    .enumerate()
                {
                    if !when.matches(host, os, screen) {
                        continue;
                    }
                    out.uses_screen |= when.screen.is_some();
                    out.matching[n].push(i);
                    for (key, item) in values.iter() {
                        if !tables[n].contains_key(key) {
                            tables[n].insert(key, item.clone());
                        }
                    }
                }
            }
        }
        preferences(doc.as_table().clone())?;
        for (n, mut table) in tables.into_iter().enumerate() {
            for (key, item) in doc.iter() {
                if !table.contains_key(key) {
                    table.insert(key, item.clone());
                }
            }
            let (prefs, tabs) = preferences(table)?;
            out.resolved[n] = prefs;
            if n == index(None) {
                out.legacy_tabs = tabs;
            }
        }
        Ok(out)
    }

    pub fn resolve(&self, builtin: Option<bool>) -> Preferences {
        self.resolved[index(builtin)].clone()
    }

    pub fn save(
        self: &Arc<Self>,
        dir: &Path,
        builtin: Option<bool>,
        new: &Preferences,
    ) -> Result<Arc<Self>> {
        let old = self.resolve(builtin);
        new.check()?;
        if *new == old {
            return Ok(self.clone());
        }
        let path = config_path(dir)?;
        if read_or(&path, "")? != self.source {
            bail!("config.toml 已修改，请重新加载后再试");
        }
        let mut doc = self.source.parse::<DocumentMut>()?;
        let mut set = |key: &str, mut value: Value| {
            let owner = self.matching[index(builtin)]
                .iter()
                .copied()
                .find(|&i| doc["rules"][i].get(key).is_some());
            let table = match owner {
                Some(i) => doc["rules"][i].as_table_mut().unwrap(),
                None => doc.as_table_mut(),
            };
            if let Some(previous) = table.get_mut(key).and_then(Item::as_value_mut) {
                *value.decor_mut() = previous.decor().clone();
                *previous = value;
            } else {
                table.insert(key, Item::Value(value));
            }
        };
        if new.font_size != old.font_size {
            set("font_size", Value::from(new.font_size as f64));
        }
        if new.tab_font_size != old.tab_font_size {
            set("tab_font_size", Value::from(new.tab_font_size as f64));
        }
        if new.padding != old.padding {
            set("padding", Value::from(new.padding as f64));
        }
        if new.mouse_hide_wait != old.mouse_hide_wait {
            set("mouse_hide_wait", Value::from(new.mouse_hide_wait));
        }
        for (key, before, after) in [
            ("vsync", old.vsync, new.vsync),
            ("copy_on_select", old.copy_on_select, new.copy_on_select),
            ("remember_window", old.remember_window, new.remember_window),
            ("step_resize", old.step_resize, new.step_resize),
            ("split_animation", old.split_animation, new.split_animation),
            (
                "adaptive_background",
                old.adaptive_background,
                new.adaptive_background,
            ),
            (
                "local_persistence",
                old.local_persistence,
                new.local_persistence,
            ),
            ("border", old.border, new.border),
        ] {
            if before != after {
                set(key, Value::from(after));
            }
        }
        if new.safe_area != old.safe_area {
            set(
                "safe_area",
                toml_edit::ser::to_document(&new.safe_area)?
                    .into_table()
                    .into_inline_table()
                    .into(),
            );
        }
        let text = doc.to_string();
        let verified = Self::parse(text, &hostname()?, env::consts::OS)?;
        ensure!(verified.resolve(builtin) == *new, "配置保存校验失败");
        atomic(&path, verified.source.as_bytes())?;
        Ok(Arc::new(verified))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    const EXAMPLE: &str = r#"
font_size = 12.5
padding = 0
vsync = false
safe_area = {top=0, right=2, bottom=0, left=2}
[[rules]]
when = {host="laptop-a", screen="main"}
font_size = 14.5
step_resize = false

[[rules]]
when = {os="macos", host=["laptop-a","laptop-b"], screen=["main","external"]}
font_size = 13
vsync = true
padding = 3
"#;
    #[test]
    fn per_key_order_and_multiple_screens() -> Result<()> {
        let rules = Rules::parse(EXAMPLE.into(), "Laptop-A", "macos")?;
        assert!(rules.uses_screen);
        let main = rules.resolve(Some(true));
        assert_eq!(main.font_size, 14.5);
        assert!(!main.step_resize && main.vsync);
        assert_eq!(main.padding, 3.);
        let external = rules.resolve(Some(false));
        assert_eq!(external.font_size, 13.);
        assert!(external.step_resize && external.vsync);
        assert_eq!(external.safe_area.right, 2.);
        assert_eq!(rules.resolve(None).font_size, 12.5);
        assert_eq!(rules.resolve(Some(true)), main);
        Ok(())
    }
    #[test]
    fn remember_window_defaults_on_and_round_trips_before_screen_selection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rules = Rules::load(dir.path())?;
        let mut prefs = rules.resolve(None);
        assert!(prefs.remember_window);
        prefs.remember_window = false;
        rules.save(dir.path(), Some(false), &prefs)?;
        assert!(!Rules::load(dir.path())?.resolve(None).remember_window);
        let by_host = Rules::parse(
            "[[rules]]\nwhen={host='laptop'}\nremember_window=false".into(),
            "laptop",
            "linux",
        )?;
        assert!(!by_host.resolve(None).remember_window);
        assert!(
            Rules::parse(
                "[[rules]]\nwhen={screen='main'}\nremember_window=false".into(),
                "laptop",
                "linux"
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn split_animation_saves_to_the_matching_rule_or_global_default() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "[[rules]]\nwhen={screen='main'}\nsplit_animation=true # laptop\n",
        )?;
        let rules = Rules::load(dir.path())?;
        let mut external = rules.resolve(Some(false));
        assert!(external.split_animation);
        external.split_animation = false;
        rules.save(dir.path(), Some(false), &external)?;
        let rules = Rules::load(dir.path())?;
        assert!(!rules.resolve(None).split_animation);
        let mut main = rules.resolve(Some(true));
        assert!(main.split_animation);
        main.split_animation = false;
        rules.save(dir.path(), Some(true), &main)?;
        assert!(fs::read_to_string(path)?.contains("split_animation=false # laptop"));
        assert!(!Rules::load(dir.path())?.resolve(Some(true)).split_animation);
        Ok(())
    }
    #[test]
    fn copy_on_select_is_opt_in_and_saves_per_rule() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(!Rules::load(dir.path())?.resolve(None).copy_on_select);
        fs::write(
            dir.path().join("config.toml"),
            "copy_on_select=true\n[[rules]]\nwhen={screen='main'}\ncopy_on_select=false\n",
        )?;
        let rules = Rules::load(dir.path())?;
        let mut main = rules.resolve(Some(true));
        assert!(!main.copy_on_select);
        assert!(rules.resolve(Some(false)).copy_on_select);
        main.copy_on_select = true;
        rules.save(dir.path(), Some(true), &main)?;
        assert!(Rules::load(dir.path())?.resolve(Some(true)).copy_on_select);
        Ok(())
    }
    #[test]
    fn mouse_hide_wait_supports_idle_typing_and_disabled_modes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(Rules::load(dir.path())?.resolve(None).mouse_hide_wait, 3.);
        fs::write(
            dir.path().join("config.toml"),
            "mouse_hide_wait = 0\n[[rules]]\nwhen = {screen='main'}\nmouse_hide_wait = -1\n",
        )?;
        let rules = Rules::load(dir.path())?;
        let mut main = rules.resolve(Some(true));
        assert_eq!(main.mouse_hide_wait, -1.);
        assert_eq!(rules.resolve(None).mouse_hide_wait, 0.);
        main.mouse_hide_wait = 0.25;
        rules.save(dir.path(), Some(true), &main)?;
        let reloaded = Rules::load(dir.path())?;
        assert_eq!(reloaded.resolve(Some(true)), main);
        assert_eq!(reloaded.resolve(Some(false)).mouse_hide_wait, 0.);
        for value in ["nan", "inf", "1e50"] {
            assert!(Rules::parse(format!("mouse_hide_wait = {value}"), "pc", "linux").is_err());
        }
        Ok(())
    }
    #[test]
    fn fallback_font_follows_screen_and_survives_size_edit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(
            dir.path().join("config.toml"),
            "fallback_font = 'Noto Sans CJK SC'\n[[rules]]\nwhen = {screen='main'}\nfallback_font = 'PingFang SC'\n",
        )?;
        let rules = Rules::load(dir.path())?;
        let mut p = rules.resolve(Some(true));
        assert_eq!(p.fallback_font.as_deref(), Some("PingFang SC"));
        p.font_size = 17.;
        let updated = rules.save(dir.path(), Some(true), &p)?;
        assert_eq!(updated.resolve(Some(true)), p);
        assert_eq!(
            updated.resolve(Some(false)).fallback_font.as_deref(),
            Some("Noto Sans CJK SC")
        );
        for invalid in ["''", "'  '", "123"] {
            assert!(Rules::parse(format!("fallback_font={invalid}"), "test", "linux").is_err());
        }
        Ok(())
    }
    #[test]
    fn tab_state_is_local_and_independent_of_display_rules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let state = dir.path().join("state/tabs.json");
        let text = "font_size=14\n[[rules]]\nwhen={screen='main'}\nfont_size=12\n";
        fs::write(&path, text)?;
        let layout = Rules::load(dir.path())?;
        assert_eq!(
            TabState::load(&state, layout.legacy_tabs)?,
            TabState::default()
        );
        assert!(!state.exists());
        let tabs = TabState {
            vertical_tabs: true,
            custom_tab_groups: true,
            sidebar_columns: 29,
        };
        tabs.save(&state)?;
        assert_eq!(fs::read_to_string(&path)?, text);
        assert_eq!(TabState::load(&state, None)?, tabs);
        assert_eq!(layout.resolve(Some(true)).font_size, 12.);
        assert_eq!(layout.resolve(Some(false)).font_size, 14.);
        Ok(())
    }
    #[test]
    fn old_tab_settings_seed_state_only_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let state = dir.path().join("tabs.json");
        let text = "sidebar_columns = 29\ncustom_tab_groups = true\nvertical_tabs = false\n";
        fs::write(&path, text)?;
        let book = Rules::load(dir.path())?;
        let mut tabs = TabState::load(&state, book.legacy_tabs)?;
        assert_eq!(
            tabs,
            TabState {
                vertical_tabs: false,
                custom_tab_groups: true,
                sidebar_columns: 29
            }
        );
        assert!(state.exists());
        tabs.vertical_tabs = true;
        tabs.save(&state)?;
        assert_eq!(
            TabState::load(&state, Rules::load(dir.path())?.legacy_tabs)?,
            tabs
        );
        assert_eq!(fs::read_to_string(path)?, text);
        Ok(())
    }
    #[test]
    fn tab_font_is_independent_and_saved_to_its_matching_rule() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let text = "font_size = 12.5\ntab_font_size = 14\n[[rules]]\nwhen = {screen='main'}\ntab_font_size = 12 # built-in\n";
        fs::write(&path, text)?;
        let rules = Rules::load(dir.path())?;
        let mut p = rules.resolve(Some(true));
        assert_eq!(p.tab_font_size, 12.);
        p.tab_font_size = 15.5;
        rules.save(dir.path(), Some(true), &p)?;
        let loaded = Rules::load(dir.path())?;
        assert_eq!(loaded.resolve(Some(true)).tab_font_size, 15.5);
        assert_eq!(loaded.resolve(Some(false)).tab_font_size, 14.);
        assert_eq!(loaded.resolve(Some(true)).font_size, 12.5);
        assert_eq!(fs::read_to_string(path)?, text.replace("12 #", "15.5 #"));
        Ok(())
    }
    #[test]
    fn host_and_os_must_both_match() -> Result<()> {
        let other = Rules::parse(EXAMPLE.into(), "laptop-b", "linux")?;
        assert!(!other.uses_screen);
        assert_eq!(other.resolve(Some(true)).font_size, 12.5);
        let host = Rules::parse(EXAMPLE.into(), "laptop-b", "macos")?;
        assert_eq!(host.resolve(Some(true)).font_size, 13.);
        Ok(())
    }
    #[test]
    fn rejects_invalid_values_and_conditions() {
        for bad in [
            "font_size=5",
            "font_size=nan",
            "font_size=41",
            "sidebar_columns=11",
            "sidebar_columns=65",
            "tab_font_size=8",
            "tab_font_size=nan",
            "tab_font_size=19",
            "padding=33",
            "vsync=1",
            "safe_area={top=-1}",
            "safe_area={botom=2}",
            "safe_area={left=161}",
            "font_siz=12",
            "[[rules]]\nfont_size=12",
            "[[rules]]\nwhen={host='other'}\nvsync='no'",
            "[[rules]]\nwhen={screen='typo'}\npadding=1",
            "[[rules]]\nwhen={host=[]}\nvsync=true",
            "[[rules]]\nwhen={user='x'}\nvsync=false",
        ] {
            assert!(Rules::parse(bad.into(), "host", "linux").is_err(), "{bad}");
        }
    }
    #[test]
    fn shortcuts_survive_display_edits_and_reload_without_pending_input() -> Result<()> {
        use crate::keys::{Action, parse_key};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let source = r#"font_size = 12
[[rules]]
when = { screen = "main" }
font_size = 14

[keys]
clear_defaults = true
[keys.normal]
"ctrl+b>escape" = "copy_mode"
'ctrl+b>"' = "split_horizontal"
"ctrl+b>ctrl+b" = 'send_text all \x02'
[keys.copy]
H = "^" # first non-blank
"#;
        fs::write(&path, source)?;
        let layout = Rules::load(dir.path())?;
        let mut prefs = layout.resolve(Some(true));
        prefs.font_size = 16.;
        let saved = layout.save(dir.path(), Some(true), &prefs)?;
        assert_eq!(fs::read_to_string(&path)?, source.replace("= 14", "= 16.0"));
        let key = |s| parse_key(s).unwrap();
        let mut keys = saved.keys.clone();
        assert_eq!(keys.press_normalized(key("alt+t")), None);
        assert_eq!(keys.copy_command(&key("shift+h")), &key("^"));
        for (suffix, action) in [
            ("escape", Action::CopyMode),
            ("quotedbl", Action::SplitHorizontal),
            ("ctrl+b", Action::Send(vec![2])),
        ] {
            assert_eq!(keys.press_normalized(key("ctrl+b")), Some(Action::Prefix));
            assert_eq!(keys.press_normalized(key(suffix)), Some(action));
        }
        assert_eq!(keys.press_normalized(key("ctrl+b")), Some(Action::Prefix));
        fs::write(&path, "[keys.normal]\n'ctrl+b>escape' = 'unknown'")?;
        assert!(Rules::load(dir.path()).is_err());
        assert_eq!(keys.press_normalized(key("escape")), Some(Action::CopyMode));
        fs::write(&path, source.replace("copy_mode", "new_tab"))?;
        let mut next = Rules::load(dir.path())?.keys.clone();
        assert_eq!(next.press_normalized(key("escape")), None);
        assert_eq!(next.press_normalized(key("ctrl+b")), Some(Action::Prefix));
        assert_eq!(next.press_normalized(key("escape")), Some(Action::NewTab));
        Ok(())
    }

    #[test]
    fn edit_only_the_winning_rule_preserves_other_values_and_comments() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let source = "# shared\nfont_size = 12.5\n\n[[rules]]\nwhen = { screen = 'main' }\n# panel\nfont_size=14.5 # notebook\n\n[[rules]]\nwhen = { screen = 'external' }\nfont_size = 13\n";
        fs::write(&path, source)?;
        let rules = Rules::load(dir.path())?;
        let mut p = rules.resolve(Some(true));
        p.font_size = 15.5;
        rules.save(dir.path(), Some(true), &p)?;
        assert_eq!(fs::read_to_string(&path)?, source.replace("14.5", "15.5"));
        assert!(rules.save(dir.path(), Some(true), &p).is_err());
        let updated = Rules::load(dir.path())?;
        p.safe_area.bottom = 2.5;
        p.local_persistence = false;
        p.vsync = !p.vsync;
        updated.save(dir.path(), Some(true), &p)?;
        let new = Rules::load(dir.path())?;
        assert_eq!(new.resolve(Some(true)), p);
        assert_eq!(new.resolve(Some(false)).font_size, 13.);
        assert!(!new.resolve(None).local_persistence);
        Ok(())
    }
    #[test]
    #[cfg(unix)]
    fn saving_font_size_preserves_dotfile_link() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("config");
        fs::create_dir(&dir)?;
        let link = dir.join("config.toml");
        let target = temp.path().join("shared.toml");
        std::os::unix::fs::symlink("../shared.toml", &link)?;
        fs::write(dir.join("local.conf"), "font_size 24")?;
        assert!(Rules::load(&dir).is_err());
        assert!(link.is_symlink());
        fs::write(&target, "font_size = 12.5\n")?;
        let rules = Rules::load(&dir)?;
        let mut prefs = rules.resolve(None);
        assert_eq!(prefs.font_size, 12.5);
        prefs.font_size = 15.5;
        rules.save(&dir, None, &prefs)?;
        assert_eq!(fs::read_link(&link)?, Path::new("../shared.toml"));
        assert_eq!(fs::read_to_string(&target)?, "font_size = 15.5\n");
        fs::write(target, "font_size = 17\n")?;
        assert_eq!(Rules::load(&dir)?.resolve(None).font_size, 17.);
        Ok(())
    }
    #[test]
    fn import_once_keeps_local_values_on_this_host() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        fs::write(
            dir.join("settings.json"),
            r#"{"font_size":12.5,"safe_area":{"top":1,"bottom":3},"padding":0,"border":true}"#,
        )?;
        fs::write(
            dir.join("local.conf"),
            "font_size 14.5 # laptop\nvsync yes\nstep_resize no\nsafe_area 1 2 3 4\n",
        )?;
        let book = Rules::load(dir)?;
        let p = book.resolve(None);
        assert_eq!(p.font_size, 14.5);
        assert_eq!(p.safe_area.left, 4.);
        assert!(p.vsync && !p.step_resize);
        let other = Rules::parse(book.source.clone(), "other", "macos")?;
        assert_eq!(other.resolve(None).font_size, 12.5);
        assert_eq!(other.resolve(None).safe_area.left, 0.);
        fs::write(dir.join("local.conf"), "font_size 9")?;
        assert_eq!(Rules::load(dir)?.resolve(None), p);
        fs::write(dir.join("config.toml"), "invalid!")?;
        assert!(Rules::load(dir).is_err());
        Ok(())
    }
    #[test]
    fn invalid_migration_writes_nothing() -> Result<()> {
        let d = tempfile::tempdir()?;
        fs::write(d.path().join("local.conf"), "step_resize maybe")?;
        assert!(Rules::load(d.path()).is_err());
        assert!(!d.path().join("config.toml").exists());
        Ok(())
    }
    #[test]
    fn safe_area_is_a_minimum_only_along_dividers() {
        let prefs = Preferences {
            padding: 7.,
            safe_area: Insets {
                top: 13.,
                right: 4.,
                bottom: 21.,
                left: 24.,
            },
            ..Default::default()
        };
        let outside = prefs.window_insets();
        assert_eq!(
            (outside.top, outside.right, outside.bottom, outside.left),
            (20., 11., 28., 31.)
        );
        let pane = prefs
            .pane_insets(gpui::Edges {
                right: true,
                bottom: true,
                ..Default::default()
            })
            .map(|e| e.inset);
        assert_eq!(
            (pane.top, pane.right, pane.bottom, pane.left),
            (20., 7., 21., 31.)
        );
    }

    #[test]
    fn defaults_and_first_save() -> Result<()> {
        let d = tempfile::tempdir()?;
        let cfg = Rules::load(d.path())?;
        let mut p = cfg.resolve(None);
        assert_eq!(p.font_size, DEFAULT_PT);
        assert!(p.step_resize && p.local_persistence && p.adaptive_background);
        p.adaptive_background = false;
        p.padding = 3.;
        cfg.save(d.path(), None, &p)?;
        assert_eq!(Rules::load(d.path())?.resolve(None), p);
        assert!(!d.path().join("servers.json").exists());
        Ok(())
    }
}
