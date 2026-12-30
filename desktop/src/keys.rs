//! Kitty-style shortcut sequences and terminal keyboard input.
//! Configuration is data: only the explicitly listed actions are recognized.
use anyhow::{Context, Result as AnyResult, bail};
use gpui::{Keystroke, Modifiers};
use std::collections::HashMap;
use toml_edit::Item;

const DEFAULT_MAPS: &[(&str, &str)] = &[
    ("command+n", "send_text all \\033n"),
    ("shift+command+t", "new_os_window"),
    ("ctrl+b>ctrl+b", "send_text all \\x02"),
    ("ctrl+b>c", "new_tab"),
    ("ctrl+b>escape", "copy_mode"),
    ("ctrl+b>g", "new_tab_picker"),
    ("alt+t", "new_tab"),
    ("ctrl+b>x", "close_window"),
    ("ctrl+b>n", "next_tab"),
    ("ctrl+b>ctrl+n", "next_tab"),
    ("ctrl+b>p", "previous_tab"),
    ("ctrl+b>ctrl+p", "previous_tab"),
    ("ctrl+b>w", "tab_picker"),
    ("ctrl+b>1", "goto_tab 1"),
    ("ctrl+b>2", "goto_tab 2"),
    ("ctrl+b>3", "goto_tab 3"),
    ("ctrl+b>4", "goto_tab 4"),
    ("ctrl+b>5", "goto_tab 5"),
    ("ctrl+b>6", "goto_tab 6"),
    ("ctrl+b>7", "goto_tab 7"),
    ("ctrl+b>8", "goto_tab 8"),
    ("ctrl+b>9", "goto_tab 9"),
    ("ctrl+b>o", "next_window"),
    ("ctrl+b>ctrl+o", "next_window"),
    ("ctrl+b>u", "move_window_forward"),
    ("ctrl+b>shift+u", "swap_with_window"),
    ("ctrl+b>q", "detach_window new-tab"),
    ("ctrl+b>shift+q", "detach_window"),
    ("ctrl+b>r", "load_config_file"),
    ("ctrl+b>=", "reset_window_sizes"),
    ("ctrl+b>m", "detach_window ask"),
    ("ctrl+b>h", "hints"),
    ("ctrl+b>shift+h", "goto_tab 1"),
    ("ctrl+b>shift+l", "goto_tab -1"),
    ("ctrl+b>i", "enable_ime"),
    ("ctrl+b>%", "split_vertical"),
    ("ctrl+b>\"", "split_horizontal"),
    ("ctrl+shift+c", "copy_to_clipboard"),
    ("ctrl+shift+v", "paste_from_clipboard"),
    ("ctrl+shift+t", "new_tab"),
    ("ctrl+shift+w", "close_window"),
    ("ctrl+shift+plus", "change_font_size all +1.0"),
    ("ctrl+shift+minus", "change_font_size all -1.0"),
    ("ctrl+shift+0", "change_font_size all 0"),
    ("ctrl+,", "settings"),
];

#[cfg(target_os = "macos")]
const PLATFORM_MAPS: &[(&str, &str)] = &[
    ("command+c", "copy_to_clipboard"),
    ("command+v", "paste_from_clipboard"),
    ("command+equal", "increase_font_size"),
    ("command+plus", "increase_font_size"),
    ("command+minus", "decrease_font_size"),
    ("command+0", "reset_font_size"),
];
#[cfg(not(target_os = "macos"))]
const PLATFORM_MAPS: &[(&str, &str)] = &[
    ("ctrl+equal", "increase_font_size"),
    ("ctrl+minus", "decrease_font_size"),
    ("ctrl+0", "reset_font_size"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Prefix,
    CopyMode,
    NewWindow,
    NewTab,
    NewTabPicker,
    ClosePane,
    NextTab,
    PreviousTab,
    GotoTab(i32),
    TabPicker,
    NextPane,
    MovePane,
    SwapPane,
    DetachPane,
    DetachWindow,
    MoveToTab,
    ResetSizes,
    SplitVertical,
    SplitHorizontal,
    Reload,
    Hints,
    EnableIme,
    Settings,
    Copy,
    Paste,
    FontIncrease,
    FontDecrease,
    FontReset,
    Send(Vec<u8>),
}

// On Linux, GPUI folds Shift+5 into "%" and clears the Shift flag. Other
// backends can report the physical key with Shift still set.
fn shifted(key: &str) -> Option<char> {
    const BASE: &[u8] = b"\x601234567890-=[]\\;',./";
    const SHIFTED: &[u8] = b"~!@#$%^&*()_+{}|:\"<>?";
    if key.len() != 1 {
        return None;
    }
    BASE.iter()
        .position(|&k| k == key.as_bytes()[0])
        .map(|i| SHIFTED[i] as char)
}

fn stroke(mut modifiers: Modifiers, key: &str) -> Keystroke {
    let mut key = key.to_ascii_lowercase();
    if modifiers.shift
        && key.len() == 1
        && (key.as_bytes()[0].is_ascii_punctuation() || key.as_bytes()[0].is_ascii_digit())
    {
        if let Some(c) = shifted(&key) {
            key.clear();
            key.push(c);
        }
        modifiers.shift = false;
    }
    Keystroke {
        modifiers,
        key,
        key_char: None,
    }
}

pub(crate) fn parse_key(key: &str) -> Result<Keystroke, String> {
    let source = key.to_ascii_lowercase();
    let mut rest = source.as_str();
    let mut modifiers = Modifiers::default();
    while rest != "+"
        && let Some((m, tail)) = rest.split_once('+')
    {
        match m {
            "ctrl" | "control" => modifiers.control = true,
            "shift" => modifiers.shift = true,
            "alt" | "opt" | "option" => modifiers.alt = true,
            "cmd" | "command" | "super" | "win" => modifiers.platform = true,
            "kitty_mod" => {
                modifiers.control = true;
                modifiers.shift = true;
            }
            _ => return Err(format!("无法识别修饰键 {m}")),
        }
        rest = tail;
    }
    let name = match rest {
        "plus" => "+",
        "minus" => "-",
        "equal" => "=",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "apostrophe" => "'",
        "quotedbl" | "double_quote" => "\"",
        "percent" => "%",
        "greater" => ">",
        "less" => "<",
        "esc" => "escape",
        "return" => "enter",
        "page_up" => "pageup",
        "page_down" => "pagedown",
        "left" | "right" | "up" | "down" | "enter" | "tab" | "space" | "escape" | "backspace"
        | "insert" | "delete" | "home" | "end" | "pageup" | "pagedown" => rest,
        _ if rest.chars().count() == 1 || function_key(rest).is_some() => rest,
        _ => return Err(format!("无法识别按键 {key}")),
    };
    Ok(stroke(modifiers, name))
}

fn parse_action(words: &[&str]) -> Result<Option<Action>, String> {
    use Action::*;
    let action = match words {
        ["no_op" | "unmap"] => return Ok(None),
        ["copy_mode"] => CopyMode,
        ["new_os_window"] => NewWindow,
        ["new_tab"] => NewTab,
        ["new_tab_picker"] => NewTabPicker,
        ["close_window"] => ClosePane,
        ["next_tab"] => NextTab,
        ["previous_tab"] => PreviousTab,
        ["goto_tab", n] => GotoTab(
            n.parse::<i32>()
                .ok()
                .filter(|&x| x == -1 || x > 0)
                .ok_or("goto_tab 需要正整数或 -1")?,
        ),
        ["tab_picker"]
        | [
            "combine",
            ":",
            "kitten",
            "tabpick_collect.py",
            ":",
            "kitten",
            "tabpick.py",
        ] => TabPicker,
        ["next_window"] => NextPane,
        ["move_window_forward"] => MovePane,
        ["swap_with_window"] => SwapPane,
        ["detach_window", "new-tab"] => DetachPane,
        ["detach_window"] => DetachWindow,
        ["detach_window", "ask"] => MoveToTab,
        ["reset_window_sizes"] => ResetSizes,
        ["split_vertical"]
        | [
            "launch",
            "--location=split" | "--location=vsplit",
            "--cwd=current",
        ] => SplitVertical,
        ["split_horizontal"] | ["launch", "--location=hsplit", "--cwd=current"] => SplitHorizontal,
        ["load_config_file"] => Reload,
        ["hints"]
        | [
            "kitten",
            "hints",
            "--type",
            "path",
            "--alphabet",
            "qfjdkslaureitywovmcxzpq",
            "--program",
            "\"-\"",
        ] => Hints,
        ["enable_ime"] => EnableIme,
        ["settings"] | ["edit_config_file"] => Settings,
        ["copy_to_clipboard"] => Copy,
        ["paste_from_clipboard"] => Paste,
        ["increase_font_size"] | ["change_font_size", "all", "+1" | "+1.0"] => FontIncrease,
        ["decrease_font_size"] | ["change_font_size", "all", "-1" | "-1.0"] => FontDecrease,
        ["reset_font_size"] | ["change_font_size", "all", "0" | "0.0"] => FontReset,
        ["send_text", "all", r"\033n" | r"\x1bn"] => Send(b"\x1bn".to_vec()),
        ["send_text", "all", r"\x02" | r"\002"] => Send(vec![2]),
        [] => return Err("缺少操作，移除映射请使用 no_op".into()),
        _ => return Err(format!("不支持该操作或参数 {}", words[0])),
    };
    Ok(Some(action))
}

// In copy mode Vim distinguishes H from h. Ordinary shortcut names keep
// their existing case-insensitive spelling, including Ctrl+B sequences.
fn copy_stroke(name: &str) -> Result<Keystroke, String> {
    if name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase() {
        parse_key(&format!("shift+{name}"))
    } else {
        parse_key(name)
    }
}

#[derive(Default, Clone, Debug)]
struct Bindings {
    normal: HashMap<Vec<Keystroke>, Action>,
    copy: HashMap<Keystroke, Keystroke>,
}

impl Bindings {
    fn bind(&mut self, name: &str, value: &str) -> Result<(), String> {
        let keys = name
            .split('>')
            .map(parse_key)
            .collect::<Result<Vec<_>, _>>()?;
        let action = parse_action(&value.split_whitespace().collect::<Vec<_>>())?;
        self.normal.retain(|old, _| {
            !old.starts_with(&keys) && !(action.is_some() && keys.starts_with(old))
        });
        if let Some(action) = action {
            self.normal.insert(keys, action);
        }
        Ok(())
    }

    fn bind_copy(&mut self, from: &str, to: &str) -> Result<(), String> {
        self.copy.insert(copy_stroke(from)?, copy_stroke(to)?);
        Ok(())
    }
}

pub(crate) fn normalized(event: &Keystroke) -> Keystroke {
    let mut key = event.key.as_str();
    if let Some(symbol) = event.key_char.as_deref()
        && symbol.len() == 1
        && symbol.as_bytes()[0].is_ascii_punctuation()
        && !event.modifiers.alt
        && !event.modifiers.platform
    {
        key = symbol;
    }
    stroke(event.modifiers, key)
}

#[derive(Clone, Debug)]
pub struct KeyMap {
    bindings: Bindings,
    pending: Vec<Keystroke>,
}

impl Default for KeyMap {
    fn default() -> Self {
        Self::from_table(None).expect("invalid built-in shortcuts")
    }
}

impl KeyMap {
    pub fn from_table(item: Option<&Item>) -> AnyResult<Self> {
        let table = item
            .map(|i| i.as_table_like().context("keys 必须是表"))
            .transpose()?;
        let clear = table
            .and_then(|t| t.get("clear_defaults"))
            .map(|v| v.as_bool().context("keys.clear_defaults 必须是布尔值"))
            .transpose()?
            .unwrap_or(false);
        let mut bindings = Bindings::default();
        if !clear {
            for &(name, action) in DEFAULT_MAPS.iter().chain(PLATFORM_MAPS) {
                bindings.bind(name, action).map_err(anyhow::Error::msg)?;
            }
        }
        if let Some(table) = table {
            for (mode, item) in table.iter() {
                match mode {
                    "clear_defaults" => continue,
                    "normal" | "copy" => {}
                    _ => bail!("未知的快捷键配置 keys.{mode}"),
                }
                let entries = item
                    .as_table_like()
                    .with_context(|| format!("keys.{mode} 必须是表"))?;
                for (key, item) in entries.iter() {
                    let value = item
                        .as_str()
                        .with_context(|| format!("keys.{mode} 的 {key} 必须是字符串"))?;
                    let result = if mode == "copy" {
                        bindings.bind_copy(key, value)
                    } else {
                        bindings.bind(key, value)
                    };
                    result
                        .map_err(anyhow::Error::msg)
                        .with_context(|| format!("keys.{mode} 的 {key}"))?;
                }
            }
        }
        // Build prefixes after every override so removing a sequence never leaves a dead prefix.
        let prefixes: Vec<_> = bindings
            .normal
            .keys()
            .flat_map(|keys| (1..keys.len()).map(|n| keys[..n].to_vec()))
            .collect();
        for keys in prefixes {
            bindings.normal.insert(keys, Action::Prefix);
        }
        Ok(Self {
            bindings,
            pending: Vec::new(),
        })
    }

    #[cfg(test)]
    pub(crate) fn from_toml(text: &str) -> AnyResult<Self> {
        let doc = text.parse::<toml_edit::DocumentMut>()?;
        Self::from_table(doc.get("keys"))
    }

    /// Apply at most one translation, even when two mappings form a cycle.
    pub(crate) fn copy_command<'a>(&'a self, key: &'a Keystroke) -> &'a Keystroke {
        self.bindings.copy.get(key).unwrap_or(key)
    }

    pub fn reset(&mut self) {
        self.pending.clear();
    }

    #[cfg(test)]
    fn press(&mut self, event: &Keystroke) -> Option<Action> {
        self.press_normalized(normalized(event))
    }

    /// None means the PTY owns this key. A failed sequence consumes its last
    /// key too, so cancelling a prefix cannot type into the foreground shell.
    pub fn press_normalized(&mut self, event: Keystroke) -> Option<Action> {
        let prefixed = !self.pending.is_empty();
        self.pending.push(event);
        let action = self.bindings.normal.get(&self.pending).cloned();
        if action != Some(Action::Prefix) {
            self.reset();
        }
        match action {
            None if prefixed => Some(Action::Send(Vec::new())),
            _ => action,
        }
    }
}

fn function_key(name: &str) -> Option<u8> {
    name.strip_prefix('f')?
        .parse::<u8>()
        .ok()
        .filter(|n| (1..=35).contains(n))
}

fn special_key(name: &str, mut modifier: u8, application_cursor: bool) -> Option<Vec<u8>> {
    let numeric = |code: u8, modifier: u8| {
        if modifier == 1 {
            format!("\x1b[{code}~").into_bytes()
        } else {
            format!("\x1b[{code};{modifier}~").into_bytes()
        }
    };
    let final_byte = match name {
        "up" => b'A',
        "down" => b'B',
        "right" => b'C',
        "left" => b'D',
        "home" => b'H',
        "end" => b'F',
        "insert" => return Some(numeric(2, modifier)),
        "delete" => return Some(numeric(3, modifier)),
        "pageup" => return Some(numeric(5, modifier)),
        "pagedown" => return Some(numeric(6, modifier)),
        _ => {
            let n = function_key(name)? - 1;
            // The upper xterm function banks alias Shift/Ctrl + F1..F12.
            modifier = 1 + ((modifier - 1) | [0, 1, 4][(n / 12) as usize]);
            let index = (n % 12) as usize;
            if index >= 4 {
                return Some(numeric(
                    [15, 17, 18, 19, 20, 21, 23, 24][index - 4],
                    modifier,
                ));
            }
            b'P' + index as u8
        }
    };
    Some(if modifier == 1 {
        vec![
            27,
            if application_cursor || final_byte >= b'P' {
                b'O'
            } else {
                b'['
            },
            final_byte,
        ]
    } else {
        format!("\x1b[1;{modifier}{}", final_byte as char).into_bytes()
    })
}

fn control_byte(key: &str) -> Option<u8> {
    Some(match key {
        "space" | " " | "2" | "@" => 0,
        "3" | "[" | "{" => 27,
        "4" | "\\" | "|" => 28,
        "5" | "]" | "}" => 29,
        "6" | "^" => 30,
        "7" | "_" | "/" | "-" => 31,
        "8" | "?" => 127,
        "backspace" => 8,
        _ if key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic() => key.as_bytes()[0] & 31,
        _ => return None,
    })
}

/// Encode a PTY key after resolving user and application shortcuts. The caller handles
/// clipboard actions and IME commits separately.
pub fn encode(event: &Keystroke, application_cursor: bool, kitty_keyboard: bool) -> Vec<u8> {
    let mods = event.modifiers;
    if mods.function {
        return Vec::new();
    }
    let key = event.key.as_str();
    let modifier = 1 + mods.shift as u8 + 2 * mods.alt as u8 + 4 * mods.control as u8;
    if mods.platform {
        // Kitty Super (Command on macOS) uses bit 3 and the unshifted key.
        // Never inject these sequences into an application in legacy mode.
        if kitty_keyboard && key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() {
            let code = key.as_bytes()[0].to_ascii_lowercase();
            return format!("\x1b[{code};{}u", modifier + 8).into_bytes();
        }
        return Vec::new();
    }
    if let Some(bytes) = special_key(key, modifier, application_cursor) {
        return bytes;
    }

    let mut bytes = Vec::with_capacity(4);
    if mods.alt {
        bytes.push(27);
    }
    if mods.control
        && let Some(code) = control_byte(key)
    {
        bytes.push(code);
        return bytes;
    }
    match key {
        "enter" | "return" => bytes.push(b'\r'),
        "escape" | "esc" => bytes.push(27),
        "tab" if mods.shift => bytes.extend_from_slice(b"\x1b[Z"),
        "tab" => bytes.push(b'\t'),
        "backspace" => bytes.push(127),
        "space" => bytes.push(b' '),
        _ => {
            if let Some(text) = event.key_char.as_deref().filter(|s| !s.is_empty()) {
                bytes.extend_from_slice(text.as_bytes());
            } else if key.chars().count() == 1 {
                if mods.shift && key.is_ascii() {
                    bytes.push(
                        shifted(key)
                            .map_or_else(|| key.as_bytes()[0].to_ascii_uppercase(), |c| c as u8),
                    );
                } else {
                    bytes.extend_from_slice(key.as_bytes());
                }
            } else {
                bytes.clear();
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;

    fn key(event: &str) -> Keystroke {
        Keystroke::parse(event).unwrap()
    }

    #[test]
    fn chrome_zoom_shortcuts() {
        let prefix = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        let mut keys = KeyMap::default();
        for (suffix, action) in [
            ("=", FontIncrease),
            ("shift-=", FontIncrease),
            ("+", FontIncrease),
            ("-", FontDecrease),
            ("0", FontReset),
        ] {
            let name = format!("{prefix}-{suffix}");
            assert_eq!(keys.press(&key(&name)), Some(action), "{name}");
        }
    }

    #[test]
    fn command_keys_require_negotiated_kitty_mode() {
        assert_eq!(KeyMap::default().press(&key("cmd-i")), None);
        assert_eq!(encode(&key("cmd-i"), false, true), b"\x1b[105;9u");
        assert_eq!(encode(&key("cmd-shift-i"), true, true), b"\x1b[105;10u");
        assert!(encode(&key("cmd-i"), false, false).is_empty());
        assert_eq!(encode(&key("ctrl-i"), false, true), b"\t");
    }

    #[test]
    fn platform_clipboard_respects_overrides_and_preserves_terminal_control_keys() {
        let mut keys = KeyMap::default();
        for (binding, action) in [("cmd-c", Copy), ("cmd-v", Paste)] {
            assert_eq!(
                keys.press(&key(binding)),
                cfg!(target_os = "macos").then_some(action)
            );
        }
        for (binding, byte) in [("ctrl-c", 3), ("ctrl-v", 22)] {
            assert_eq!(keys.press(&key(binding)), None);
            assert_eq!(encode(&key(binding), false, false), vec![byte]);
        }
        let mut custom =
            KeyMap::from_toml("[keys.normal]\n'cmd+c'='new_tab'\n'command+v'='no_op'").unwrap();
        assert_eq!(custom.press(&key("cmd-c")), Some(NewTab));
        assert_eq!(custom.press(&key("cmd-v")), None);
        assert_eq!(
            KeyMap::from_toml("[keys]\nclear_defaults = true")
                .unwrap()
                .press(&key("cmd-c")),
            None
        );
    }

    #[test]
    fn kitty_default_sequences_and_tab_numbers() {
        let mut keys = KeyMap::default();
        for (binding, action) in [
            ("alt-t", NewTab),
            ("cmd-n", Send(vec![27, b'n'])),
            ("cmd-shift-t", NewWindow),
            ("ctrl-shift-c", Copy),
            ("ctrl-shift-v", Paste),
            ("ctrl-shift-t", NewTab),
            ("ctrl-shift-w", ClosePane),
            ("ctrl-,", Settings),
            ("ctrl-shift-=", FontIncrease),
            ("ctrl-+", FontIncrease),
            ("ctrl-shift--", FontDecrease),
            ("ctrl-_", FontDecrease),
            ("ctrl-shift-0", FontReset),
            ("ctrl-)", FontReset),
        ] {
            assert_eq!(keys.press(&key(binding)), Some(action), "{binding}");
        }
        for (suffix, action) in [
            ("ctrl-b", Send(vec![2])),
            ("c", NewTab),
            ("g", NewTabPicker),
            ("x", ClosePane),
            ("n", NextTab),
            ("ctrl-n", NextTab),
            ("p", PreviousTab),
            ("ctrl-p", PreviousTab),
            ("w", TabPicker),
            ("o", NextPane),
            ("ctrl-o", NextPane),
            ("u", MovePane),
            ("shift-u", SwapPane),
            ("q", DetachPane),
            ("shift-q", DetachWindow),
            ("m", MoveToTab),
            ("r", Reload),
            ("=", ResetSizes),
            ("h", Hints),
            ("i", EnableIme),
            ("shift-h", GotoTab(1)),
            ("shift-l", GotoTab(-1)),
            ("%", SplitVertical),
            ("shift-5", SplitVertical),
            ("\"", SplitHorizontal),
            ("shift-'", SplitHorizontal),
        ] {
            assert_eq!(keys.press(&key("ctrl-b")), Some(Prefix));
            assert_eq!(keys.press(&key(suffix)), Some(action), "{suffix}");
        }
        for n in 1..=9 {
            assert_eq!(keys.press(&key("ctrl-b")), Some(Prefix));
            assert_eq!(keys.press(&key(&n.to_string())), Some(GotoTab(n)));
        }
    }

    #[test]
    fn prefixes_cancel_without_leaking_to_the_shell() {
        let mut keys = KeyMap::default();
        assert_eq!(keys.press(&key("ctrl-c")), None);
        assert_eq!(keys.press(&key("ctrl-b")), Some(Prefix));
        assert_eq!(keys.press(&key("escape")), Some(CopyMode));
        for invalid in ["z", "enter", "alt-t"] {
            assert_eq!(keys.press(&key("ctrl-b")), Some(Prefix));
            assert_eq!(keys.press(&key(invalid)), Some(Send(vec![])));
            assert_eq!(keys.press(&key("c")), None);
        }
        keys.press(&key("ctrl-b"));
        keys.reset();
        assert_eq!(keys.press(&key("n")), None);
    }

    #[test]
    fn reload_replaces_mappings_and_clears_pending_prefix() {
        let mut keys = KeyMap::default();
        assert_eq!(keys.press(&key("ctrl-b")), Some(Prefix));
        keys = KeyMap::from_toml("[keys]\nclear_defaults=true\n[keys.normal]\n'alt+t'='next_tab'")
            .unwrap();
        assert_eq!(keys.press(&key("c")), None);
        assert_eq!(keys.press(&key("ctrl-b")), None);
        assert_eq!(keys.press(&key("alt-t")), Some(NextTab));
    }
    #[test]
    fn override_remove_and_reset() {
        let mut keys = KeyMap::from_toml(
            "[keys.normal]\n'ctrl+b>c'='next_tab'\n'alt+t'='no_op'\n'alt+v>n>1'='goto_tab 2'",
        )
        .unwrap();
        assert_eq!(keys.press(&key("alt-t")), None);
        assert_eq!(keys.press(&key("ctrl-b")), Some(Prefix));
        assert_eq!(keys.press(&key("c")), Some(NextTab));
        assert_eq!(keys.press(&key("alt-v")), Some(Prefix));
        assert_eq!(keys.press(&key("n")), Some(Prefix));
        assert_eq!(keys.press(&key("1")), Some(GotoTab(2)));
        let mut keys = KeyMap::from_toml("[keys.normal]\n'ctrl+b'='no_op'").unwrap();
        assert_eq!(keys.press(&key("ctrl-b")), None);
        assert_eq!(keys.press(&key("alt-t")), Some(NewTab));
        let mut keys =
            KeyMap::from_toml("[keys]\nclear_defaults=true\n[keys.normal]\n'ctrl++'='settings'")
                .unwrap();
        assert_eq!(keys.press(&key("alt-t")), None);
        assert_eq!(keys.press(&key("ctrl-+")), Some(Settings));
    }

    #[test]
    fn copy_mappings_are_case_sensitive_and_separate_from_shortcuts() {
        let mut map = KeyMap::from_toml(
            "[keys.normal]\n'shift+h'='new_tab'\n[keys.copy]\nH='^'\nL='$'\nj='K'\nK='j'",
        )
        .unwrap();
        assert_eq!(map.press(&key("shift-h")), Some(NewTab));
        assert_eq!(map.press(&key("shift-l")), None);
        assert_eq!(map.copy_command(&key("shift-h")), &key("^"));
        assert_eq!(map.copy_command(&key("shift-l")), &key("$"));
        assert_eq!(map.copy_command(&key("h")), &key("h"));
        assert_eq!(map.copy_command(&key("j")), &key("shift-k"));
        assert_eq!(map.copy_command(&key("shift-k")), &key("j"));
    }

    #[test]
    fn copy_mappings_require_an_explicit_mode() {
        let mut map = KeyMap::from_toml("[keys.copy]\nH='^'\nL='$'").unwrap();
        for key_name in ["h", "l", "shift-h", "shift-l"] {
            assert_eq!(map.press(&key(key_name)), None, "{key_name}");
        }
    }

    #[test]
    fn invalid_mappings_reject_the_whole_table() {
        for bad in [
            "keys = 1",
            "keys.clear_defaults = 'yes'",
            "keys.unknown = {}",
            "keys.copy = []",
            "keys.normal.H = '^'",
            "keys.copy.H = 'new_tab'",
            "keys.copy.'ctrl+b>H' = '^'",
            "keys.normal.'ctrl+' = 'new_tab'",
            "keys.normal.'ctrl+b>' = 'new_tab'",
            "keys.normal.'ctrl++t' = 'next_tab'",
            "keys.normal.'alt+t' = 3",
            "keys.normal.'alt+t' = 'goto_tab 0'",
            "keys.normal.'alt+t' = 'kitten shell.py'",
            "keys.normal.'alt+t' = 'launch --location=split --cwd=current sh'",
            "keys.normal.'alt+t' = 'combine : run script'",
            "keys.normal.'alt+t' = 'send_text all command'",
        ] {
            assert!(KeyMap::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn text_modifiers_and_control_bytes() {
        for c in b'a'..=b'z' {
            let binding = format!("ctrl-{}", c as char);
            assert_eq!(encode(&key(&binding), false, false), [c & 31]);
        }
        for (event, bytes) in [
            ("alt-a", "\x1ba"),
            ("ctrl-alt-c", "\x1b\x03"),
            ("shift-x", "X"),
            ("shift-5", "%"),
            ("ctrl-space", "\0"),
            ("ctrl-[", "\x1b"),
            ("ctrl-\\", "\x1c"),
            ("ctrl-]", "\x1d"),
            ("ctrl-6", "\x1e"),
            ("ctrl-/", "\x1f"),
            ("ctrl-?", "\x7f"),
            ("backspace", "\x7f"),
            ("ctrl-backspace", "\x08"),
            ("space", " "),
            ("enter", "\r"),
            ("tab", "\t"),
            ("shift-tab", "\x1b[Z"),
            ("escape", "\x1b"),
            ("cmd-q", ""),
        ] {
            assert_eq!(
                encode(&key(event), false, false),
                bytes.as_bytes(),
                "{event}"
            );
        }
        let mut composed = key("a");
        composed.key_char = Some("中文🙂".into());
        assert_eq!(encode(&composed, false, false), "中文🙂".as_bytes());
    }

    #[test]
    fn application_cursor_navigation_and_function_keys() {
        for (event, app_cursor, bytes) in [
            ("up", false, "\x1b[A"),
            ("up", true, "\x1bOA"),
            ("left", true, "\x1bOD"),
            ("right", false, "\x1b[C"),
            ("ctrl-down", true, "\x1b[1;5B"),
            ("alt-right", false, "\x1b[1;3C"),
            ("shift-home", true, "\x1b[1;2H"),
            ("end", true, "\x1bOF"),
            ("delete", true, "\x1b[3~"),
            ("pageup", false, "\x1b[5~"),
            ("ctrl-alt-pagedown", false, "\x1b[6;7~"),
            ("f1", false, "\x1bOP"),
            ("f4", true, "\x1bOS"),
            ("shift-f2", false, "\x1b[1;2Q"),
            ("f5", false, "\x1b[15~"),
            ("ctrl-f12", true, "\x1b[24;5~"),
        ] {
            assert_eq!(
                encode(&key(event), app_cursor, false),
                bytes.as_bytes(),
                "{event}"
            );
        }
    }
}
