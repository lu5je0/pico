//! Right-click retains its press point. Once the gesture crosses the drag
//! threshold it can only move a group or a tab, never open a context menu.
use super::*;

pub(in crate::app::chrome) fn dragged(origin: Point<Pixels>, at: Point<Pixels>) -> bool {
    let d = at - origin;
    f32::from(d.x).hypot(f32::from(d.y)) >= 5.
}

enum Source {
    Group(Host),
    Tab(usize),
}
pub struct RightDrag {
    source: Source,
    origin: Point<Pixels>,
    pos: Point<Pixels>,
    pub(in crate::app::chrome) moving: bool,
}
impl RightDrag {
    pub(super) fn group(host: Host, origin: Point<Pixels>) -> Self {
        Self {
            source: Source::Group(host),
            origin,
            pos: origin,
            moving: false,
        }
    }
    pub(in crate::app::chrome) fn tab(key: usize, origin: Point<Pixels>) -> Self {
        Self {
            source: Source::Tab(key),
            origin,
            pos: origin,
            moving: false,
        }
    }
    pub(in crate::app::chrome) fn update(&mut self, pos: Point<Pixels>) {
        self.pos = pos;
        self.moving |= dragged(self.origin, pos);
    }
}

impl Sidebar {
    pub(super) fn order_groups(&mut self, groups: &mut [Group], custom: bool) {
        // Keep independent orders when switching between hosts and custom groups.
        let present = |id: &Host| {
            matches!(id, Host::Custom(_)) != custom || groups.iter().any(|g| &g.host == id)
        };
        self.order.retain(present);
        self.aliases.retain(|h, _| present(h));
        self.folded.retain(present);
        for g in groups.iter() {
            if !self.order.contains(&g.host) {
                self.order.push(g.host.clone());
            }
        }
        groups.sort_by_key(|g| self.order.iter().position(|h| h == &g.host));
    }
    fn move_to(&mut self, from: &Host, to: &Host) {
        let index = |id: &Host| self.order.iter().position(|h| h == id);
        if let (Some(a), Some(b)) = (index(from), index(to)) {
            let group = self.order.remove(a);
            self.order.insert(b, group);
        }
    }
    fn hit(&self, p: Point<Pixels>) -> Option<&(Host, f32, f32)> {
        let pt = p - self.origin;
        let y = f32::from(pt.y);
        if !(0. ..self.width).contains(&f32::from(pt.x)) || !(0. ..self.viewport).contains(&y) {
            return None;
        }
        self.hits
            .iter()
            .find(|(_, top, bottom)| y >= *top && y < *bottom + 10.)
    }
    // Resolve the slot from the target group's rows, not the global tab
    // order. A header (including a folded group) means "append".
    fn target(&self, at: Point<Pixels>) -> Option<(&Option<String>, f32, Option<usize>)> {
        let (Host::Custom(name), top, bottom) = self.hit(at)? else {
            return None;
        };
        let y = f32::from((at - self.origin).y);
        let offset = y - top - HEADER;
        let row = (offset >= 0. && y < *bottom).then(|| (offset / ROW).round() as usize);
        Some((name, *top, row))
    }

    pub(super) fn marker(
        &self,
        drag: Option<&Drag>,
        mouse: Point<Pixels>,
        tabs: &[Tab],
    ) -> Option<Div> {
        let (key, at) = match drag? {
            Drag::Tab { key, press, .. } if dragged(*press, mouse) => (*key, mouse),
            Drag::Right(d) if d.moving => match &d.source {
                Source::Group(id) => return self.group_marker(id, d.pos),
                Source::Tab(key) => (*key, d.pos),
            },
            _ => return None,
        };
        let (name, top, row) = self.target(at)?;
        if &tabs.iter().find(|tab| tab.key == key)?.sidebar_group == name {
            return None;
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .absolute()
                        .left(px(MARGIN))
                        .right(px(MARGIN))
                        .rounded(px(6.))
                        .top(px(top))
                        .h(px(HEADER))
                        .bg(rgba(0xeac58d22))
                        .border_1()
                        .border_color(rgb(0xeac58d)),
                )
                .when_some(row, |d, n| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(MARGIN + 18.))
                            .right(px(MARGIN))
                            .top(px(top + HEADER + n as f32 * ROW - 1.))
                            .h(px(2.))
                            .bg(rgb(0xeac58d)),
                    )
                }),
        )
    }

    fn group_marker(&self, id: &Host, at: Point<Pixels>) -> Option<Div> {
        let (target, y, bottom) = self.hit(at)?;
        if id == target {
            return None;
        }
        let line = div()
            .absolute()
            .left(px(MARGIN))
            .right(px(MARGIN))
            .rounded(px(6.));
        let (_, from, _) = self.hits.iter().find(|(h, ..)| h == id)?;
        Some(
            line.top(px(if from < y {
                bottom + 2.
            } else {
                (y - 4.).max(0.)
            }))
            .h(px(2.))
            .bg(rgb(0xeac58d)),
        )
    }
}

fn group_slot(indices: impl Iterator<Item = usize>, row: Option<usize>) -> Option<usize> {
    let mut end = None;
    for (n, index) in indices.enumerate() {
        if row == Some(n) {
            return Some(index);
        }
        end = Some(index + 1);
    }
    end
}

impl Desktop {
    // Resolve against live tabs at release. Neither passing over a group nor
    // cancelling a drag should change membership or remove the last tab.
    pub(in crate::app) fn sidebar_drop(
        &mut self,
        at: Point<Pixels>,
        from: Option<usize>,
    ) -> Option<(Option<String>, usize)> {
        if !self.settings.tabs.vertical_tabs || !self.settings.tabs.custom_tab_groups {
            return None;
        }
        let (name, _, row) = self.sidebar.target(at)?;
        if from.is_some_and(|i| &self.tabs[i].sidebar_group == name) {
            return None;
        }
        let indices = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(i, t)| (&t.sidebar_group == name).then_some(i));
        let index = group_slot(indices, row)?;
        let name = name.clone();
        self.sidebar.folded.remove(&Host::Custom(name.clone()));
        Some((name, index))
    }

    pub(in crate::app::chrome) fn move_to_sidebar_group(
        &mut self,
        key: usize,
        at: Point<Pixels>,
    ) -> bool {
        let Some(i) = self.tabs.iter().position(|tab| tab.key == key) else {
            return false;
        };
        let Some((name, slot)) = self.sidebar_drop(at, Some(i)) else {
            return false;
        };
        let active = self.tabs[self.tab].key;
        let mut tab = self.tabs.remove(i);
        tab.sidebar_group = name;
        self.tabs.insert(slot - usize::from(i < slot), tab);
        self.tab = self.tabs.iter().position(|t| t.key == active).unwrap();
        true
    }

    pub(in crate::app::chrome) fn finish_right_drag(
        &mut self,
        mut drag: RightDrag,
        at: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        drag.update(at);
        if !drag.moving {
            match drag.source {
                Source::Group(id) => {
                    if let Some(g) = self.host_groups(cx).into_iter().find(|g| g.host == id) {
                        self.popup(Layer::GroupMenu(id, g.name, drag.origin), w, cx);
                    }
                }
                Source::Tab(key) => {
                    if let Some(i) = self.tabs.iter().position(|tab| tab.key == key) {
                        self.switch(i, w, cx);
                        self.popup(Layer::TabMenu(Some(drag.origin)), w, cx);
                    }
                }
            }
            return;
        }
        let Some((target, ..)) = self.sidebar.hit(at).cloned() else {
            return;
        };
        match drag.source {
            Source::Group(id) => self.sidebar.move_to(&id, &target),
            Source::Tab(key) => {
                if !self.move_to_sidebar_group(key, at)
                    && let Some(i) = self.tabs.iter().position(|tab| tab.key == key)
                {
                    let active = self.tabs[self.tab].key;
                    self.rail.reorder(&mut self.tabs, i, at);
                    self.tab = self.tabs.iter().position(|t| t.key == active).unwrap();
                }
            }
        }
    }

    pub(in crate::app) fn dissolve_group(&mut self, id: Host, cx: &App) -> Result<()> {
        let groups = self.host_groups(cx);
        let group = groups
            .iter()
            .find(|g| g.host == id)
            .ok_or_else(|| anyhow::anyhow!("分组已关闭"))?;
        // The persistent split tree and active tab are independent of UI groups.
        for &i in &group.tabs {
            match &id {
                Host::Custom(Some(_)) => self.tabs[i].sidebar_group = None,
                Host::Custom(None) | Host::Ungrouped => return Ok(()),
                _ => self.tabs[i].skip_host_group = true,
            }
        }
        self.sidebar.folded.remove(&id);
        self.sidebar.aliases.remove(&id);
        self.sidebar.positions.remove(&id);
        self.sidebar.order.retain(|host| host != &id);
        self.sidebar
            .folded
            .remove(&if matches!(id, Host::Custom(_)) {
                Host::Custom(None)
            } else {
                Host::Ungrouped
            });
        Ok(())
    }

    pub(in crate::app) fn rename_group(&mut self, id: Host, name: String, cx: &App) -> Result<()> {
        let groups = self.host_groups(cx);
        anyhow::ensure!(groups.iter().any(|g| g.host == id), "分组已关闭");
        anyhow::ensure!(
            !groups.iter().any(|g| g.host != id && g.name == name),
            "已有同名分组"
        );
        if let Host::Custom(old) = &id {
            for tab in &mut self.tabs {
                if tab.sidebar_group == *old {
                    tab.sidebar_group = Some(name.clone())
                }
            }
            let next = Host::Custom(Some(name));
            if let Some(slot) = self.sidebar.order.iter_mut().find(|h| **h == id) {
                *slot = next.clone();
            }
            if self.sidebar.folded.remove(&id) {
                self.sidebar.folded.insert(next.clone());
            }
            if let Some((_, host)) = &mut self.sidebar.selected
                && *host == id
            {
                *host = next;
            }
        } else {
            self.sidebar.aliases.insert(id, name);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Host, RightDrag, Sidebar};
    use gpui::{point, px};
    #[test]
    fn custom_drop_uses_row_midpoints_and_folded_headers() {
        let group = Some("dev".to_owned());
        let side = Sidebar {
            origin: point(px(10.), px(80.)),
            width: 200.,
            viewport: 300.,
            hits: vec![
                (Host::Custom(group.clone()), -10., 96.),
                (Host::Custom(None), 106., 138.),
                (Host::Local, 148., 180.),
            ],
            ..Default::default()
        };
        let at = |y: f32| side.target(point(px(42.), px(80. + y)));
        assert_eq!(at(5.), Some((&group, -10., None)));
        assert_eq!(at(30.).unwrap().2, Some(0));
        assert_eq!(at(53.).unwrap().2, Some(1));
        assert_eq!(at(91.).unwrap().2, Some(2));
        assert_eq!(at(120.), Some((&None, 106., None)));
        assert!(at(160.).is_none());
        assert!(at(260.).is_none());
    }

    #[test]
    fn slots_skip_interleaved_tabs_and_append_on_header() {
        let slot = |row| super::group_slot([1, 4, 6].into_iter(), row);
        assert_eq!(slot(Some(0)), Some(1));
        assert_eq!(slot(Some(1)), Some(4));
        assert_eq!(slot(Some(3)), Some(7));
        assert_eq!(slot(None), Some(7));
        assert_eq!(super::group_slot(std::iter::empty(), None), None);
    }

    #[test]
    fn right_click_keeps_anchor_and_drag_never_becomes_click_again() {
        let p = point(px(91.), px(81.));
        let mut drag = RightDrag::tab(3, p);
        drag.update(point(px(94.), px(82.)));
        assert!(!drag.moving);
        assert_eq!(drag.origin, p);
        drag.update(point(px(95.), px(84.)));
        drag.update(p);
        assert!(drag.moving);
    }
    #[test]
    fn right_drag_reorders_without_changing_membership() {
        let a = Host::Custom(Some("dev".into()));
        let b = Host::Custom(Some("logs".into()));
        let mut side = Sidebar {
            order: vec![Host::Local, a.clone(), b.clone()],
            width: 210.,
            viewport: 450.,
            origin: point(px(73.), px(106.)),
            hits: vec![(a.clone(), 8., 75.), (b.clone(), 85., 180.)],
            ..Default::default()
        };
        let target = side.hit(point(px(108.), px(201.))).unwrap().0.clone();
        assert_eq!(target, b);
        side.move_to(&a, &target);
        assert_eq!(side.order, [Host::Local, b, a]);
        assert!(side.hit(point(px(300.), px(201.))).is_none());
    }
}
