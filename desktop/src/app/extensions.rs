//! One LuaJIT state per window. Compile the key index once, and borrow the
//! clipboard on demand for input events, never on terminal output.
use super::{Target, View};
use crate::{
    keys,
    terminal::{PasteSource, Program},
};
use anyhow::{Context, Result, bail};
use gpui::{App, ClipboardEntry, ClipboardItem, Keystroke};
use mlua::{Function, Lua, Table, chunk::ChunkMode};
use std::{collections::HashMap, path::Path};

#[derive(Clone, Copy)]
pub(super) enum Input<'a> {
    Key(&'a Keystroke),
    Paste(PasteSource),
}

impl Input<'_> {
    pub(super) fn paste_source(self) -> PasteSource {
        match self {
            Self::Key(_) => PasteSource::System,
            Self::Paste(source) => source,
        }
    }
}

pub(super) struct Extensions {
    lua: Lua,
    bindings: HashMap<Keystroke, Table>,
    fixed_speed: f32,
    resolve_speed: Option<Function>,
    listeners: Vec<Function>,
    dispatch: Function,
}

#[derive(Debug, PartialEq)]
pub(super) enum Effect {
    Pass,
    Consume,
    NativePaste(Option<ClipboardItem>),
    Paste(String),
    Send(Vec<u8>),
    Key(Keystroke),
    Image(&'static str),
    Prepare {
        item: ClipboardItem,
        complete: Function,
        image_filter: Option<crate::terminal::ImageFilter>,
    },
}

fn status(lua: &Lua, program: Option<&Program>) -> mlua::Result<Option<Table>> {
    let Some(p) = program else { return Ok(None) };
    let t = lua.create_table()?;
    t.set("id", p.id.as_str())?;
    t.set("app", p.app.as_str())?;
    t.set("state", p.state)?;
    t.set("kind", p.kind)?;
    t.set("progress", p.progress)?;
    t.set("title", p.title.as_str())?;
    t.set("message", p.message.as_str())?;
    Ok(Some(t))
}

impl Extensions {
    pub fn load(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("init.lua");
        if !path.try_exists()? {
            return Ok(None);
        }
        Self::compile(dir, &std::fs::read_to_string(&path)?)
            .with_context(|| format!("LuaJIT · {}", path.display()))
            .map(Some)
    }

    fn compile(dir: &Path, script: &str) -> Result<Self> {
        let lua = Lua::new();
        // Never look for modules in the shell's cwd or LUA_PATH.
        let package = lua.globals().get::<Table>("package")?;
        let root = dir.canonicalize()?.join("lua");
        let root = root
            .to_str()
            .filter(|s| !s.contains([';', '?']))
            .context("Lua 模块路径无效")?;
        package.set("path", format!("{root}/?.lua;{root}/?/init.lua"))?;
        package.set("cpath", "")?;
        let (module, finish) = lua
            .load(include_str!("extensions.lua"))
            .set_name("@pico.lua")
            .eval::<(Table, Function)>()?;
        lua.register_module("pico", module)?;
        lua.load(script)
            .set_mode(ChunkMode::Text)
            .set_name("@init.lua")
            .exec()?;
        let (registrations, events, dispatch, wheel) =
            finish.call::<(Table, Table, Function, Table)>(())?;
        let mut bindings = HashMap::<Keystroke, Table>::new();
        for row in registrations.sequence_values::<Table>() {
            let row = row?;
            let key = keys::parse_key(&row.get::<String>("key")?).map_err(anyhow::Error::msg)?;
            let rules = match bindings.entry(key) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(lua.create_table()?),
            };
            rules.raw_push(row)?;
        }
        let listeners = events.sequence_values().collect::<mlua::Result<_>>()?;
        Ok(Self {
            lua,
            bindings,
            fixed_speed: wheel.get("fixed")?,
            resolve_speed: wheel.get("resolve")?,
            listeners,
            dispatch,
        })
    }

    pub fn scroll_speed(&self, view: &View, cx: &App) -> Result<f32> {
        let Some(resolve) = &self.resolve_speed else {
            return Ok(self.fixed_speed);
        };
        Ok(resolve.call(self.pane(view, cx)?)?)
    }

    fn pane(&self, view: &View, cx: &App) -> mlua::Result<Table> {
        let pane = view.read(cx);
        let t = self.lua.create_table()?;
        t.set("id", view.entity_id().as_u64())?;
        t.set("title", pane.title())?;
        t.set("persistent", pane.session_id().is_some())?;
        t.set("ssh", !pane.is_local())?;
        t.set("paste_events", pane.paste_events())?;
        t.set("mouse_tracking", pane.tracks_mouse())?;
        t.set("alternate_screen", pane.alternate_screen())?;
        t.set("bracketed_paste", pane.bracketed_paste())?;
        if let Target::Ssh { host, .. } = &pane.target {
            t.set("hostname", host.host.as_str())?;
        }
        t.set("program", status(&self.lua, pane.programs().root())?)?;
        Ok(t)
    }

    pub fn changed(&self, view: &View, p: Option<&Program>, cx: &App) -> Result<()> {
        for f in &self.listeners {
            let pane = self.pane(view, cx)?;
            pane.set("program", status(&self.lua, p)?)?;
            f.call::<()>(pane)?;
        }
        Ok(())
    }

    // Unbound keystrokes never enter Lua.
    pub fn input(&self, input: Input<'_>, view: &View, cx: &App) -> Result<Effect> {
        let bindings = match input {
            Input::Key(key) => match self.bindings.get(key) {
                Some(rules) => Some(rules),
                None => return Ok(Effect::Pass),
            },
            Input::Paste(_) => None,
        };
        let pane = view.read(cx);
        if pane.exit.is_some() {
            return Ok(Effect::Pass);
        }
        let effect = self.invoke(bindings, self.pane(view, cx)?, || {
            input.paste_source().read(cx)
        })?;
        if let Effect::Paste(text) = &effect
            && !pane.bracketed_paste()
            && text.contains(['\r', '\n'])
        {
            bail!("程序未启用括号粘贴，无法安全粘贴多行文本");
        }
        Ok(effect)
    }

    fn invoke(
        &self,
        bindings: Option<&Table>,
        pane: Table,
        read: impl FnOnce() -> Option<ClipboardItem>,
    ) -> Result<Effect> {
        // A single snapshot for MIME inspection and text. Lua never gets image bytes.
        let mut image_mime = None;
        let mut snapshot = None;
        let mut read = Some(read);
        let (action, arg, complete, plan): (
            String,
            Option<String>,
            Option<Function>,
            Option<Table>,
        ) = self.lua.scope(|scope| {
            let clipboard = scope.create_function_mut(|_, ()| {
                snapshot = read.take().and_then(|f| f());
                if matches!(
                    snapshot
                        .as_ref()
                        .and_then(|item| item.metadata())
                        .map(String::as_str),
                    Some("text/uri-list" | "application/x-finder-paths")
                ) {
                    return Ok((Some("text/uri-list"), None));
                }
                Ok(match snapshot.as_ref().and_then(|i| i.entries().first()) {
                    Some(ClipboardEntry::Image(i)) => {
                        image_mime = Some(i.format.mime_type());
                        (image_mime, None)
                    }
                    Some(ClipboardEntry::String(s)) => (Some("text/plain"), Some(s.text().clone())),
                    None => (None, None),
                })
            })?;
            self.dispatch.call((bindings, pane, clipboard))
        })?;
        Ok(match action.as_str() {
            "pass" => Effect::Pass,
            "native" => Effect::NativePaste(match read {
                Some(read) => read(),
                None => snapshot,
            }),
            "consume" => Effect::Consume,
            "paste" => Effect::Paste(arg.context("paste 缺少文本")?),
            "send" => Effect::Send(arg.context("send_text 缺少文本")?.into_bytes()),
            "key" => {
                let key = keys::parse_key(&arg.context("send_key 缺少按键")?)
                    .map_err(anyhow::Error::msg)?;
                Effect::Key(key)
            }
            "prepare" => Effect::Prepare {
                item: snapshot.context("剪贴板没有文件")?,
                complete: complete.context("缺少粘贴回调")?,
                image_filter: plan
                    .map(|plan| -> Result<_> {
                        let mime = plan.get::<String>("mime")?;
                        let command = plan.get::<Vec<String>>("command")?;
                        crate::terminal::ImageFilter::new(&mime, command)
                    })
                    .transpose()?,
            },
            "image" => Effect::Image(image_mime.context("剪贴板没有图片")?),
            _ => bail!("未知的 Lua 操作 {action}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Image, ImageFormat};

    #[test]
    fn wheel_conditions_only_run_on_demand_and_last_match_wins() -> Result<()> {
        let ext = Extensions::compile(
            Path::new("."),
            r#"
            local pico = require("pico")
            calls = 0
            pico.scroll.set_speed(1.5)
            pico.scroll.set_speed(2, { when = function(p)
                calls = calls + 1
                assert(not pcall(pico.clipboard.text))
                assert(not pcall(pico.scroll.set_speed, 4))
                assert(not pcall(p.send_text, p, "bad"))
                return p:is_ssh() and p:mouse_tracking()
            end })
            pico.scroll.set_speed(3, { when = function(p)
                calls = calls + 1
                return p:alternate_screen() and p:bracketed_paste()
            end })
            for _, invalid in ipairs({0, -1, 81, 0/0, math.huge, "2"}) do
                assert(not pcall(pico.scroll.set_speed, invalid))
            end
            assert(not pcall(pico.scroll.set_speed, 2, {when="bad"}))
            assert(not pcall(pico.keymap.set, "a", print, {app="bad"}))
            assert(not pcall(pico.paste.set_handler, print, {app="bad"}))
            pico.on("program_changed", function(p) assert(p:app() == nil) end)
        "#,
        )?;
        let data = ext.lua.create_table()?;
        ext.listeners[0].call::<()>(data.clone())?;
        let calls = || ext.lua.globals().get::<i32>("calls");
        assert_eq!(calls()?, 0);
        let resolve = ext.resolve_speed.as_ref().unwrap();
        assert_eq!(resolve.call::<f32>(&data)?, 1.5);
        data.set("ssh", true)?;
        data.set("mouse_tracking", true)?;
        assert_eq!(resolve.call::<f32>(&data)?, 2.);
        data.set("alternate_screen", true)?;
        data.set("bracketed_paste", true)?;
        assert_eq!(resolve.call::<f32>(&data)?, 3.);
        assert_eq!(calls()?, 5);
        Ok(())
    }

    #[test]
    fn wheel_fixed_speed_and_reload_need_no_lua_callback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("init.lua");
        std::fs::write(
            &path,
            r#"
            local scroll = require("pico").scroll
            scroll.set_speed(4, {when = error})
            scroll.set_speed(0.5)
        "#,
        )?;
        let ext = Extensions::load(dir.path())?.unwrap();
        assert!(ext.resolve_speed.is_none());
        assert_eq!(ext.fixed_speed, 0.5);
        std::fs::write(path, "")?;
        let ext = Extensions::load(dir.path())?.unwrap();
        assert!(ext.resolve_speed.is_none());
        assert_eq!(ext.fixed_speed, 1.);
        Ok(())
    }

    #[test]
    fn paste_requests_share_the_snapshot_and_do_not_recurse() -> Result<()> {
        let ext = Extensions::compile(
            Path::new("."),
            r#"
            local pico = require("pico")
            pico.keymap.set("ctrl+v", error)
            pico.keymap.set("ctrl+v", function(p)
                assert(pico.clipboard.text() == "hello")
                p:paste_clipboard()
            end, {when=function(p) return p:is_ssh() end})
            pico.paste.set_handler(error)
            pico.paste.set_handler(function(p, clipboard)
                assert(not pcall(p.paste_clipboard, p))
                assert(clipboard:has_text() and clipboard:text() == "hello")
                if p:title() == "native" then return pico.pass end
                p:paste(clipboard:text() .. "!")
            end, {when=function(p)
                assert(not pcall(pico.clipboard.text))
                return p:is_ssh()
            end})
        "#,
        )?;
        let data = ext.lua.create_table()?;
        data.set("ssh", true)?;
        let key = keys::parse_key("ctrl+v").unwrap();
        let clip = || Some(ClipboardItem::new_string("hello".into()));
        for rules in [ext.bindings.get(&key), None] {
            data.set("title", "custom")?;
            assert_eq!(
                ext.invoke(rules, data.clone(), clip)?,
                Effect::Paste("hello!".into())
            );
            data.set("title", "native")?;
            assert_eq!(
                ext.invoke(rules, data.clone(), clip)?,
                Effect::NativePaste(clip())
            );
        }
        Ok(())
    }

    #[test]
    fn unmatched_paste_uses_native_and_condition_errors_are_not_ignored() -> Result<()> {
        let ext = Extensions::compile(
            Path::new("."),
            r#"
            local pico = require("pico")
            pico.paste.set_handler(error, {when=function(p)
                if p:is_ssh() then error("test condition failed") end
                return false
            end})
        "#,
        )?;
        let data = ext.lua.create_table()?;
        assert_eq!(
            ext.invoke(None, data.clone(), || None)?,
            Effect::NativePaste(None)
        );
        data.set("ssh", true)?;
        assert!(ext.invoke(None, data, || panic!()).is_err());
        Ok(())
    }

    #[test]
    fn luajit_module_matches_only_the_active_program() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("lua"))?;
        std::fs::write(
            dir.path().join("init.lua"),
            "assert(jit.version:match('LuaJIT')); require('example')",
        )?;
        std::fs::write(
            dir.path().join("lua/example.lua"),
            r#"
            local pico=require('pico')
            pico.keymap.set("ctrl+v", function(pane)
                assert(pane:program().app == "example")
                if pico.clipboard.has_image() then return pico.clipboard.paste_image() end
                if pico.clipboard.has_text() then return pane:paste(pico.clipboard.text()) end
                return pico.pass
            end, {when=function(p) return p:app() == "example" end})
        "#,
        )?;
        let ext = Extensions::load(dir.path())?.unwrap();
        let key = keys::parse_key("ctrl+v").unwrap();
        let binding = ext.bindings.get(&key);
        let data = ext.lua.create_table()?;
        assert_eq!(
            ext.invoke(binding, data.clone(), || panic!())?,
            Effect::Pass
        );
        let mut p = Program {
            id: String::new(),
            app: "other".into(),
            state: "idle",
            kind: None,
            progress: None,
            title: String::new(),
            message: String::new(),
        };
        data.set("program", status(&ext.lua, Some(&p))?)?;
        assert_eq!(
            ext.invoke(binding, data.clone(), || panic!())?,
            Effect::Pass
        );
        p.app = "example".into();
        data.set("program", status(&ext.lua, Some(&p))?)?;
        let url = "https://example.org/中文";
        assert_eq!(
            ext.invoke(binding, data.clone(), || Some(ClipboardItem::new_string(
                url.into()
            )))?,
            Effect::Paste(url.into())
        );
        assert_eq!(
            ext.invoke(binding, data.clone(), || Some(ClipboardItem::new_image(
                &Image::from_bytes(ImageFormat::Png, vec![42])
            )))?,
            Effect::Image("image/png")
        );
        assert_eq!(ext.invoke(binding, data, || None)?, Effect::Pass);
        Ok(())
    }

    #[test]
    fn file_completion_is_scoped_to_text_on_the_originating_pane() -> Result<()> {
        let ext = Extensions::compile(
            Path::new("."),
            r#"
            local pico = require("pico")
            pico.keymap.set("ctrl+v", function(pane)
                assert(pico.clipboard.has_files() and not pico.clipboard.has_text())
                return pane:prepare_files(function(paths)
                    assert(not pcall(pico.clipboard.text))
                    pane:paste(paths)
                end)
            end)
        "#,
        )?;
        let key = keys::parse_key("ctrl+v").unwrap();
        let binding = ext.bindings.get(&key);
        let effect = ext.invoke(binding, ext.lua.create_table()?, || {
            Some(ClipboardItem::new_string_with_metadata(
                "file:///tmp/native".into(),
                "text/uri-list".into(),
            ))
        })?;
        let Effect::Prepare {
            complete,
            image_filter: None,
            ..
        } = effect
        else {
            panic!("missing completion")
        };
        assert_eq!(complete.call::<String>("/tmp/path")?, "/tmp/path");
        Ok(())
    }

    #[test]
    fn image_filter_is_opt_in_and_never_runs_on_file_lists() -> Result<()> {
        let script = r#"
            local pico=require("pico")
            pico.keymap.set("ctrl+v",function(pane)
                return pane:prepare_files(function(path) pane:paste(path) end, {
                    image_filter = function(mime)
                        assert(mime == "image/tiff" or mime == "image/png")
                        if mime == "image/tiff" then
                            return { mime = "image/png", command = {"/usr/bin/demo","{input}","{output}"} }
                        end
                    end
                })
            end)
        "#;
        let ext = Extensions::compile(Path::new("."), script)?;
        let key = keys::parse_key("ctrl+v").unwrap();
        let binding = ext.bindings.get(&key);
        for (clip, enabled) in [
            (
                ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Tiff, vec![1])),
                true,
            ),
            (
                ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, vec![2])),
                false,
            ),
            (
                ClipboardItem::new_string_with_metadata(
                    "file:///tmp/image.tiff".into(),
                    "text/uri-list".into(),
                ),
                false,
            ),
        ] {
            let result = ext.invoke(binding, ext.lua.create_table()?, || Some(clip))?;
            let Effect::Prepare {
                complete,
                image_filter,
                ..
            } = result
            else {
                panic!("missing prepare")
            };
            assert_eq!(image_filter.is_some(), enabled);
            assert_eq!(complete.call::<String>("/tmp/demo.png")?, "/tmp/demo.png");
        }
        Ok(())
    }

    #[test]
    fn no_clipboard_reads_for_unrelated_actions_or_events() -> Result<()> {
        let ext = Extensions::compile(
            Path::new("."),
            r#"
            local pico=require('pico')
            pico.on('program_changed', function(pane, status)
                assert(not pcall(pico.clipboard.text))
                assert(status == nil)
            end)
            pico.keymap.set('ctrl+t', function(pane) pane:send_key('ctrl+c') end)
        "#,
        )?;
        ext.listeners[0].call::<()>(ext.lua.create_table()?)?;
        let binding = ext.bindings.get(&keys::parse_key("ctrl+t").unwrap());
        assert_eq!(
            ext.invoke(binding, ext.lua.create_table()?, || panic!())?,
            Effect::Key(keys::parse_key("ctrl+c").unwrap())
        );
        Ok(())
    }
}
