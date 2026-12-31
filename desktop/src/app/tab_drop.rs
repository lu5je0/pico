//! Moving a tab transfers its existing pane entities, including split ratios,
//! terminal state and PTYs. Only the destination installs new window observers.
use super::*;
use std::time::Duration;

pub(super) struct SideRow {
    pub top: f32,
    pub index: usize,
    pub group: usize,
}

#[derive(Default)]
pub(super) struct Rail {
    inset: f32,
    width: f32,
    step: f32,
    pub positions: motion::TabPositions,
    sidebar: Option<(f32, Vec<SideRow>)>,
}

impl Rail {
    pub fn is_vertical(&self) -> bool {
        self.sidebar.is_some()
    }

    pub fn update(&mut self, viewport: Size<Pixels>, width: f32, positions: motion::TabPositions) {
        *self = Self {
            inset: (f32::from(viewport.width) - width) / 2.,
            width,
            step: positions.width + motion::GAP,
            positions,
            sidebar: None,
        };
    }

    pub fn vertical(&mut self, inset: f32, width: f32, height: f32, step: f32, rows: Vec<SideRow>) {
        *self = Self {
            inset,
            width,
            step,
            sidebar: Some((height, rows)),
            ..Self::default()
        };
    }

    // Only rotate slots in the same group, even if the underlying tab indices
    // are interleaved. A mouse gesture cannot change a session's host.
    pub fn reorder<T>(&self, tabs: &mut [T], index: usize, point: Point<Pixels>) -> Option<usize> {
        let (_, rows) = self.sidebar.as_ref()?;
        let Some(from) = rows.iter().position(|r| r.index == index) else {
            return Some(index);
        };
        let y = f32::from(point.y) - self.inset - chrome::BAR_HEIGHT;
        let Some(to) = rows
            .iter()
            .position(|r| r.group == rows[from].group && (0. ..self.step).contains(&(y - r.top)))
        else {
            return Some(index);
        };
        // A background PTY can exit between the last layout and this event.
        if rows.iter().any(|r| r.index >= tabs.len()) {
            return Some(index);
        }
        let mut i = from;
        while i != to {
            let next = if i < to { i + 1 } else { i - 1 };
            tabs.swap(rows[i].index, rows[next].index);
            i = next;
        }
        Some(rows[to].index)
    }

    // Surface coordinates exclude the window's shadow. The first visible
    // tab may have a nonzero index when the strip has overflowed.
    pub(super) fn tab_left(&self, index: usize) -> f32 {
        if self.sidebar.is_some() {
            return self.width + 4.;
        }
        super::chrome::RAIL_LEFT
            + self
                .positions
                .cells
                .get(index.saturating_sub(self.positions.start))
                .map(|c| c.left)
                .unwrap_or_default()
    }

    // Allow small deviations at the strip's edges while dragging horizontally.
    pub fn inside(&self, p: Point<Pixels>) -> bool {
        let x = f32::from(p.x) - self.inset;
        let y = f32::from(p.y) - self.inset;
        let (edge, below) = if cfg!(target_os = "macos") {
            // A neighbouring window may start right at the edge of this one.
            (0., 3.)
        } else {
            (7., 7.)
        };
        if let Some((height, _)) = &self.sidebar {
            return (-edge..=chrome::BAR_HEIGHT + height + below).contains(&y)
                && (-edge..self.width + edge).contains(&x);
        }
        (-edge..=super::chrome::BAR_HEIGHT + below).contains(&y)
            && (-edge..self.width + edge).contains(&x)
    }

    pub(super) fn strip_x(&self, p: Point<Pixels>) -> f32 {
        f32::from(p.x) - self.inset - super::chrome::RAIL_LEFT
    }

    fn block_slot(&self, p: Point<Pixels>, count: usize) -> usize {
        if self.sidebar.is_some() || !self.inside(p) {
            return count;
        }
        let x = self.strip_x(p);
        self.positions
            .blocks
            .iter()
            .find(|b| x < b.center())
            .map_or(count, |b| b.tabs.start.min(count))
    }

    fn slot(&self, p: Point<Pixels>, count: usize) -> usize {
        if !self.inside(p) || self.step <= 0. {
            return count;
        }
        if let Some((_, rows)) = &self.sidebar {
            let y = f32::from(p.y) - self.inset - chrome::BAR_HEIGHT;
            return rows
                .iter()
                .find(|r| y < r.top + self.step / 2.)
                .map_or(count, |r| r.index.min(count));
        }
        let x = self.strip_x(p);
        let offset = self
            .positions
            .cells
            .partition_point(|cell| x >= cell.center() + motion::GAP / 2.);
        (self.positions.start + offset).min(count)
    }
}

impl Desktop {
    pub(super) fn receive_tabs(
        &mut self,
        tabs: Vec<Tab>,
        active: usize,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for view in tabs.iter().flat_map(|tab| tab.root.leaves()) {
            self.watch(&view, w, cx);
            view.update(cx, |p, cx| {
                p.pt = self.pt;
                p.padding = self.settings.padding;
                p.fallback_font.clone_from(&self.settings.fallback_font);
                cx.notify()
            });
        }
        self.tabs.splice(index..index, tabs);
        self.switch(index + active, w, cx);
    }

    pub(super) fn drop_tabs(
        &mut self,
        keys: Vec<usize>,
        whole_group: bool,
        pos: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = w.window_handle().downcast::<Self>() else {
            return;
        };
        let hit = Pointer::at_release(w, pos);
        #[cfg(target_os = "macos")]
        let display_id = mac::pointer_display(Some((w, pos)), cx);
        #[cfg(not(target_os = "macos"))]
        let display_id = None;
        // A Wayland pointer remains grabbed by the source through button-up.
        // Wait for the compositor's leave/enter pair, without blocking input.
        let wait = if matches!(hit, Pointer::Compositor) {
            42
        } else {
            0
        };
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(wait))
                .await;
            let _ = cx.update(|cx| {
                let destination = cx
                    .windows()
                    .into_iter()
                    .filter_map(|h| h.downcast::<Desktop>())
                    .filter(|h| *h != source)
                    .find_map(|h| {
                        h.update(cx, |_, w, _| hit.over(w))
                            .ok()
                            .flatten()
                            .map(|p| (h, p))
                    });
                let _ = source.update(cx, |s, w, cx| {
                    // Other tabs or a background PTY may have exited during handoff.
                    let Some(i) = s.tabs.iter().position(|t| Some(&t.key) == keys.first()) else {
                        return;
                    };
                    let range = i..i + keys.len();
                    let Some(batch) = s.tabs.get(range.clone()) else {
                        return;
                    };
                    if !batch.iter().map(|t| t.key).eq(keys) {
                        return;
                    }
                    let mut tabs = batch.to_vec();
                    let active = if range.contains(&s.tab) { s.tab - i } else { 0 };
                    let moved = if let Some((handle, position)) = destination {
                        handle.update(cx, |other, target, cx| {
                            let index = if whole_group {
                                position.map_or(other.tabs.len(), |p| {
                                    other.rail.block_slot(p, other.tabs.len())
                                })
                            } else if let Some((name, slot)) =
                                position.and_then(|p| other.sidebar_drop(p, None))
                            {
                                tabs[0].sidebar_group = name;
                                slot
                            } else {
                                position.map_or(other.tabs.len(), |p| {
                                    if other.settings.tabs.custom_tab_groups
                                        && !other.rail.is_vertical()
                                        && other.rail.inside(p)
                                        && let Some(slot) =
                                            other.rail.positions.before_group(other.rail.strip_x(p))
                                    {
                                        tabs[0].sidebar_group = None;
                                        return slot.min(other.tabs.len());
                                    }
                                    other.rail.slot(p, other.tabs.len())
                                })
                            };
                            other.receive_tabs(tabs, active, index, target, cx);
                            target.activate_window();
                        })
                    } else if whole_group || s.tabs.len() > 1 {
                        create_window(
                            First::Detached(tabs, active, s.pt - s.settings.font_size),
                            display_id,
                            cx,
                        )
                        .map(|_new| {
                            #[cfg(target_os = "macos")]
                            let _ = _new.update(cx, |_, target, _| mac::offset_window(w, target));
                        })
                    } else {
                        return;
                    };
                    // Never destroy the source or the shell on a failed handoff.
                    match moved {
                        Ok(()) => s.remove_tabs(range, w, cx),
                        Err(err) => eprintln!("无法移动标签页 · {err:#}"),
                    }
                });
            });
        })
        .detach();
    }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
enum Pointer {
    Compositor,
    #[cfg(target_os = "macos")]
    Mac(Option<(isize, Point<Pixels>)>),
    #[cfg(target_os = "linux")]
    Screen(Point<Pixels>),
    #[cfg(target_os = "linux")]
    X11(Vec<(Bounds<Pixels>, Point<Pixels>)>),
}

impl Pointer {
    fn at_release(w: &Window, pos: Point<Pixels>) -> Self {
        #[cfg(target_os = "linux")]
        {
            if std::env::var_os("WAYLAND_DISPLAY").is_some()
                || std::env::var_os("WAYLAND_SOCKET").is_some()
            {
                return Self::Compositor;
            }
            if let Some(path) = x11_pointer(w.scale_factor()) {
                return Self::X11(path);
            }
        }
        #[cfg(target_os = "macos")]
        {
            Self::Mac(mac::target(w, pos))
        }
        #[cfg(target_os = "linux")]
        {
            Self::Screen(w.bounds().origin + pos)
        }
    }

    // Wayland has no global window origins. Enter gives us the target but
    // GPUI only updates its local mouse position on the next motion event.
    fn over(&self, w: &Window) -> Option<Option<Point<Pixels>>> {
        match self {
            Pointer::Compositor => w.is_window_hovered().then_some(None),
            #[cfg(target_os = "macos")]
            Pointer::Mac(hit) => {
                hit.and_then(|(id, p)| (mac::window_number(w) == Some(id)).then_some(Some(p)))
            }
            #[cfg(target_os = "linux")]
            Pointer::Screen(p) => w.bounds().contains(p).then(|| Some(*p - w.bounds().origin)),
            #[cfg(target_os = "linux")]
            Pointer::X11(path) => {
                let b = w.bounds();
                path.iter()
                    .find(|(r, _)| {
                        (r.origin.x - b.origin.x).abs() < px(1.)
                            && (r.origin.y - b.origin.y).abs() < px(1.)
                            && (r.size.width - b.size.width).abs() < px(1.)
                            && (r.size.height - b.size.height).abs() < px(1.)
                    })
                    .map(|(_, p)| Some(*p))
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn x11_pointer(scale: f32) -> Option<Vec<(Bounds<Pixels>, Point<Pixels>)>> {
    use x11rb::{connection::Connection, protocol::xproto::ConnectionExt};
    // GPUI 0.2.2's X11 raw handle is unimplemented. Use only the topmost
    // child chain so an obscured window doesn't receive the tab.
    let (connection, screen) = x11rb::connect(None).ok()?;
    let mut current = connection.setup().roots[screen].root;
    let mut path = Vec::new();
    for _ in 0..12 {
        let p = connection.query_pointer(current).ok()?.reply().ok()?;
        if current != connection.setup().roots[screen].root {
            let g = connection.get_geometry(current).ok()?.reply().ok()?;
            let logical = |v: f32| px(v / scale);
            let local = point(logical(p.win_x as f32), logical(p.win_y as f32));
            let root = point(logical(p.root_x as f32), logical(p.root_y as f32));
            path.push((
                Bounds::new(
                    root - local,
                    size(logical(g.width as f32), logical(g.height as f32)),
                ),
                local,
            ));
        }
        if p.child == 0 {
            break;
        }
        current = p.child;
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::Rail;
    use gpui::{point, px, size};
    #[cfg(target_os = "macos")]
    #[test]
    fn short_drag_can_detach_or_enter_an_adjacent_window() {
        let mut rail = Rail::default();
        rail.update(
            size(px(900.), px(700.)),
            900.,
            super::motion::TabPositions::new(200. - super::motion::GAP, 0, [0.; 4]),
        );
        assert!(rail.inside(point(px(180.), px(30.))));
        assert!(!rail.inside(point(px(180.), px(32.))));
        assert!(!rail.inside(point(px(180.), px(-1.))));
        assert!(!rail.inside(point(px(900.), px(14.))));
        assert_eq!(rail.slot(point(px(180.), px(14.)), 2), 0);
        assert_eq!(rail.slot(point(px(180.), px(210.)), 2), 2);
    }

    #[test]
    fn keyboard_menu_tracks_the_visible_slot_on_resize() {
        let mut rail = Rail::default();
        let left = super::super::chrome::RAIL_LEFT;
        rail.update(
            size(px(1100.), px(700.)),
            1098.,
            super::motion::TabPositions::new(204. - super::motion::GAP, 0, [0.; 4]),
        );
        assert_eq!(rail.tab_left(1), left + 204.);
        rail.update(
            size(px(640.), px(700.)),
            494.,
            super::motion::TabPositions::new(82.5 - super::motion::GAP, 3, [0.; 4]),
        );
        assert_eq!(rail.tab_left(3), left);
        assert_eq!(rail.tab_left(4), left + 82.5);
    }

    #[test]
    fn group_headers_do_not_shift_drop_or_menu_indices() {
        let mut rail = Rail::default();
        let left = super::super::chrome::RAIL_LEFT;
        let positions = super::motion::TabPositions::new(100., 0, [80., 0., 80., 0.]);
        let third = left + positions.cells[2].left;
        rail.update(size(px(900.), px(700.)), 900., positions);
        assert_eq!(rail.tab_left(2), third);
        for (x, index) in [(third - 60., 2), (third + 30., 2), (third + 80., 3)] {
            assert_eq!(rail.slot(point(px(x), px(14.)), 4), index);
        }
    }

    #[test]
    fn vertical_drag_uses_visual_rows_and_preserves_other_hosts() {
        let mut rail = Rail::default();
        let y = 12. + super::chrome::BAR_HEIGHT;
        let at = |row: usize| point(px(150.), px(y + 45. + row as f32 * 36.));
        rail.vertical(
            12.,
            200.,
            400.,
            36.,
            [0, 2, 3, 1]
                .into_iter()
                .enumerate()
                .map(|(i, index)| super::SideRow {
                    index,
                    group: usize::from(i == 3),
                    top: 35. + 36. * i as f32,
                })
                .collect(),
        );
        assert!(rail.inside(at(2)));
        assert!(!rail.inside(point(px(260.), at(2).y)));
        let mut tabs = ['a', 'x', 'b', 'c'];
        assert_eq!(rail.reorder(&mut tabs, 0, at(2)), Some(3));
        assert_eq!(tabs, ['b', 'x', 'c', 'a']);
        assert_eq!(rail.reorder(&mut tabs, 3, at(3)), Some(3));
        assert_eq!(rail.slot(at(1), 4), 2);
        assert_eq!(rail.tab_left(3), 204.);
    }

    #[test]
    fn strip_drop_respects_shadows_and_hidden_tabs() {
        let mut rail = Rail::default();
        let left = super::super::chrome::RAIL_LEFT;
        rail.update(
            size(px(900.), px(700.)),
            802.,
            super::motion::TabPositions::new(100. - super::motion::GAP, 3, [0.; 6]),
        );
        assert!(rail.inside(point(px(97.), px(67.))));
        assert!(!rail.inside(point(px(120.), px(25.))));
        assert!(!rail.inside(point(px(120.), px(112.))));
        assert_eq!(rail.slot(point(px(left + 52.), px(67.)), 12), 3);
        assert_eq!(rail.slot(point(px(left + 113.), px(67.)), 12), 4);
        assert_eq!(rail.slot(point(px(821.), px(67.)), 12), 9);
        assert_eq!(rail.slot(point(px(370.), px(300.)), 12), 12);
    }
}
