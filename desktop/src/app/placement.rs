//! Restore window geometry independently of the portable appearance settings.
use super::*;
use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Geometry {
    size: Size<Pixels>,
    // Relative to the display's usable area. Wayland owns placement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<Point<Pixels>>,
    maximized: bool,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            size: if cfg!(target_os = "macos") {
                size(px(1021.), px(816. + chrome::BAR_HEIGHT))
            } else {
                size(px(1113.), px(883.))
            },
            position: None,
            maximized: false,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct History {
    last: String,
    displays: BTreeMap<String, Geometry>,
    #[serde(skip)]
    dirty: bool,
}
impl Global for History {}

impl History {
    fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn record(&mut self, key: String, geometry: Geometry) {
        if self.last != key || self.displays.get(&key) != Some(&geometry) {
            self.displays.insert(key.clone(), geometry);
            self.last = key;
            self.dirty = true;
        }
    }

    fn save(&mut self, path: &Path) -> Result<()> {
        if self.dirty {
            config::atomic(path, &serde_json::to_vec_pretty(self)?)?;
            self.dirty = false;
        }
        Ok(())
    }
}

struct Screen {
    key: String,
    area: Bounds<Pixels>,
}

impl Screen {
    fn from_display(display: &dyn PlatformDisplay) -> Self {
        let key = match display.uuid() {
            Ok(id) if !id.is_nil() => id.to_string(),
            _ => format!("display-{}", u32::from(display.id())),
        };
        #[cfg(target_os = "macos")]
        let area = mac::visible_area(display.id()).unwrap_or_else(|| display.bounds());
        #[cfg(not(target_os = "macos"))]
        let area = display.bounds();
        Self { key, area }
    }
}

fn fit(geometry: Geometry, area: Bounds<Pixels>, inset: Pixels) -> WindowBounds {
    let minimum = size(px(480.), px(360.)).map(|v| v - 2. * inset);
    let sz = geometry.size.max(&minimum).min(&area.size);
    let available = point(area.size.width - sz.width, area.size.height - sz.height);
    let origin = geometry
        .position
        .unwrap_or_else(|| available.map(|v| (v / 2.).floor()))
        .max(&Point::default())
        .min(&available);
    let bounds = Bounds::new(area.origin + origin, sz).dilate(inset);
    if geometry.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

fn capture(w: &Window, screen: &Screen, inset: Pixels) -> Geometry {
    let bounds = w.bounds().inset(inset);
    Geometry {
        size: bounds.size,
        position: cfg!(target_os = "macos").then(|| bounds.origin - screen.area.origin),
        maximized: false,
    }
}

pub(super) fn prepare(settings: &Settings, cx: &mut App) -> Result<()> {
    if settings.remember_window && !cx.has_global::<History>() {
        let path = config::window_state_path();
        let history =
            History::load(&path).with_context(|| format!("读取 {} 失败", path.display()))?;
        cx.set_global(history);
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Placement {
    // Wayland reports the actual output after the surface is mapped.
    expected: Option<String>,
    // A different output may need another normal size after unmaximizing.
    resize_on_restore: bool,
    normal: Geometry,
}

impl Placement {
    pub fn new(
        source: Option<&Window>,
        id: Option<DisplayId>,
        settings: &Settings,
        cx: &mut App,
    ) -> Result<(WindowBounds, Self)> {
        let inset = px(sizing::shadow(settings));
        if !settings.remember_window {
            let normal = Geometry::default();
            let area = id
                .and_then(|id| cx.find_display(id))
                .map(|display| Screen::from_display(display.as_ref()).area)
                .unwrap_or_else(|| Bounds::new(Point::default(), normal.size));
            return Ok((fit(normal, area, inset), Self::default()));
        }
        prepare(settings, cx)?;
        let history = cx.global::<History>();
        let source_display = source.and_then(|w| w.display(cx));
        let inherited = source.filter(|w| !sizing::tiled(w));
        let displays: Vec<_> = cx
            .displays()
            .iter()
            .map(|d| (d.id(), Screen::from_display(d.as_ref())))
            .collect();
        let target = id.or_else(|| source_display.as_ref().map(|d| d.id()));
        let screen = displays
            .iter()
            .find(|(id, _)| Some(*id) == target)
            .or_else(|| displays.iter().find(|(_, s)| s.key == history.last))
            .or_else(|| displays.first())
            .map(|(_, s)| s);
        // Wayland's output list can still be empty on the first frame.
        let key = screen.map_or(&history.last, |s| &s.key);
        let mut normal = history.displays.get(key).copied().unwrap_or_default();
        if let (Some(w), Some(screen)) = (inherited, screen) {
            normal = capture(w, screen, inset);
            if target != source_display.as_ref().map(|d| d.id()) {
                normal.position = None;
            }
        }
        if inherited.is_some() || (source.is_none() && !cx.windows().is_empty()) {
            normal.position = normal.position.map(|p| p + point(px(24.), px(24.)));
        }
        let area = screen.map_or_else(|| Bounds::new(Point::default(), normal.size), |s| s.area);
        let expected = (cfg!(target_os = "linux") && inherited.is_none()).then(|| key.clone());
        Ok((
            fit(normal, area, inset),
            Self {
                expected,
                resize_on_restore: false,
                normal,
            },
        ))
    }

    pub fn update(&mut self, settings: &Settings, w: &mut Window, cx: &mut App) {
        if !settings.remember_window {
            *self = Self::default();
            return;
        }
        if w.is_fullscreen() || (!w.is_maximized() && sizing::tiled(w)) {
            return;
        }
        let Some(display) = w.display(cx) else { return };
        let screen = Screen::from_display(display.as_ref());
        let inset = px(sizing::shadow(settings));
        if let Some(expected) = self.expected.take()
            && !expected.is_empty()
            && expected != screen.key
        {
            self.normal = cx
                .global::<History>()
                .displays
                .get(&screen.key)
                .copied()
                .unwrap_or_default();
            self.resize_on_restore = true;
            cx.global_mut::<History>()
                .record(screen.key.clone(), self.normal);
            if self.normal.maximized != w.is_maximized() {
                w.zoom_window();
                return;
            }
        }
        if !w.is_maximized() && std::mem::take(&mut self.resize_on_restore) {
            let size = fit(self.normal, screen.area, inset).get_bounds().size;
            if size != w.bounds().size {
                w.resize(size);
                return;
            }
        }
        if w.is_maximized() {
            self.normal.maximized = true;
        } else {
            self.normal = capture(w, &screen, inset);
        }
        cx.global_mut::<History>().record(screen.key, self.normal);
    }
}

// Keep movement in memory. Only closing a window writes to disk.
pub(super) fn save(cx: &mut App) {
    let path = config::window_state_path();
    if let Err(e) = cx.global_mut::<History>().save(&path) {
        eprintln!("保存 {} 失败 · {e:#}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, Geometry, History, WindowBounds, fit, point, px, size};

    #[test]
    fn centers_on_the_usable_area_and_keeps_shadow_outside() {
        let area = Bounds::new(point(px(0.), px(25.)), size(px(1441.), px(901.)));
        let saved = Geometry {
            size: size(px(900.), px(600.)),
            ..Default::default()
        };
        let inset = px(72.);
        let bounds = fit(saved, area, inset).get_bounds();
        assert_eq!(bounds.inset(inset).origin, point(px(270.), px(175.)));
        assert_eq!(bounds.inset(inset).size, saved.size);
    }

    #[test]
    fn maximized_keeps_normal_bounds_visible_on_a_smaller_display() {
        let area = Bounds::new(point(px(0.), px(25.)), size(px(1024.), px(720.)));
        let saved = Geometry {
            size: size(px(1500.), px(640.)),
            position: Some(point(px(-20.), px(500.))),
            maximized: true,
        };
        let WindowBounds::Maximized(bounds) = fit(saved, area, px(0.)) else {
            panic!("expected maximized window");
        };
        assert_eq!(bounds.origin, point(px(0.), px(105.)));
        assert_eq!(bounds.size, size(px(1024.), px(640.)));
    }

    #[test]
    fn history_preserves_each_display_and_omits_wayland_positions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        let mut history = History::load(&path).unwrap();
        let first = Geometry {
            position: Some(point(px(24.), px(60.))),
            ..Default::default()
        };
        let second = Geometry {
            size: size(px(757.), px(448.)),
            maximized: true,
            ..Default::default()
        };
        history.record("first".into(), first);
        history.record("second".into(), second);
        assert!(!path.exists());
        history.save(&path).unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(json["displays"]["second"].get("position").is_none());
        let mut loaded = History::load(&path).unwrap();
        assert_eq!(loaded.last, "second");
        assert_eq!(loaded.displays["first"], first);
        assert_eq!(loaded.displays["second"], second);
        loaded.record("second".into(), second);
        assert!(!loaded.dirty);
    }
}
