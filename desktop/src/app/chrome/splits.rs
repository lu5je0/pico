//! Render the workspace tree and its draggable dividers.
use super::*;
use std::time::{Duration, Instant};

const SEPARATOR: f32 = if cfg!(target_os = "macos") { 0.5 } else { 1. };
const SPLIT_DURATION: Duration = Duration::from_millis(80);

pub(super) fn divider_cursor(vertical: bool) -> CursorStyle {
    if vertical {
        CursorStyle::ResizeLeftRight
    } else {
        CursorStyle::ResizeUpDown
    }
}

// Animate only the immediate parent of the changed leaf. The session tree
// always contains the final ratios, including during recovery snapshots.
#[derive(Debug, PartialEq)]
struct Slot {
    path: Vec<bool>,
    vertical: bool,
    before: bool,
    share: f32,
}

impl Slot {
    // Keep the new pane centered on its final slot. Only the old pane's
    // clipping edge travels across the parent during a split.
    fn positions(&self, extent: f32, visible: f32) -> (f32, f32, f32) {
        let span = (extent - SEPARATOR).max(0.) * self.share;
        let taken = (span + SEPARATOR) * visible;
        let start = if self.before { 0. } else { extent - span };
        let line = if self.before {
            taken - SEPARATOR
        } else {
            extent - taken
        };
        (span, start, line)
    }
}

fn slot<T: PartialEq>(root: &pico_core::splits::Node<T>, pane: &T) -> Option<Slot> {
    use pico_core::splits::Node::{Leaf, Split};
    let Split {
        vertical,
        fraction,
        left,
        right,
    } = root
    else {
        return None;
    };
    for (before, child) in [(true, left), (false, right)] {
        if matches!(child.as_ref(), Leaf(id) if id == pane) {
            return Some(Slot {
                path: vec![],
                vertical: *vertical,
                before,
                share: if before { *fraction } else { 1. - *fraction },
            });
        }
        if let Some(mut slot) = slot(child, pane) {
            slot.path.insert(0, !before);
            return Some(slot);
        }
    }
    None
}

// Critically damped step, normalized so both ends land exactly on the seam.
fn progress(t: f32) -> f32 {
    let step = |x: f32| 1. - (1. + x) * (-x).exp();
    step(8.5 * t.clamp(0., 1.)) / step(8.5)
}

pub(in crate::app) struct SplitMotion {
    tab: usize,
    pane: EntityId,
    slot: Slot,
    started: Instant,
    visible: f32,
    closing: Option<(Entity<terminal::FrozenPane>, f32)>,
}

impl SplitMotion {
    pub(in crate::app) fn open(tab: &Tab, pane: &View) -> Option<Self> {
        Some(Self {
            tab: tab.key,
            pane: pane.entity_id(),
            slot: slot(&tab.root, pane)?,
            started: Instant::now(),
            visible: 0.,
            closing: None,
        })
    }

    pub(in crate::app) fn close(
        tab: &Tab,
        pane: &View,
        previous: Option<&Self>,
        cx: &mut App,
    ) -> Option<Self> {
        let mut motion = Self::open(tab, pane)?;
        let from = previous
            .filter(|p| p.pane == motion.pane && p.closing.is_none())
            .map_or(1., |p| p.visible);
        motion.closing = Some((pane.update(cx, |p, cx| p.snapshot(cx))?, from));
        Some(motion)
    }

    fn scale(&self) -> f32 {
        // Quantize to keep the number of temporary font atlas sizes bounded.
        1. - ((1. - self.visible) * 20.).round() / 200.
    }

    fn layer(&self, base: AnyElement, pane: AnyElement, width: f32, height: f32) -> AnyElement {
        let axis = self.slot.vertical;
        let extent = if axis { width } else { height };
        let (span, start, line) = self.slot.positions(extent, self.visible);
        let (x, y, w, h) = if axis {
            (start, 0., span, height)
        } else {
            (0., start, width, span)
        };
        let dx = w * (1. - self.scale()) * 0.5;
        let dy = h * (1. - self.scale()) * 0.5;
        let shift = if self.slot.before {
            line + SEPARATOR
        } else {
            0.
        };
        let base_span = if self.slot.before {
            extent - shift
        } else {
            line
        };
        let at = |offset: f32, length: f32| {
            div().absolute().map(|d| {
                if axis {
                    d.left(px(offset)).top_0().w(px(length)).h_full()
                } else {
                    d.top(px(offset)).left_0().h(px(length)).w_full()
                }
            })
        };
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(
                at(shift, base_span)
                    .overflow_hidden()
                    .child(at(0., extent).child(base)),
            )
            // Keep the moving edge behind the fading terminal contents.
            .child(at(line, SEPARATOR).opacity(self.visible).bg(rgb(0x504945)))
            .child(
                div()
                    .absolute()
                    .left(px(x + dx))
                    .top(px(y + dy))
                    .w(px(w - 2. * dx))
                    .h(px(h - 2. * dy))
                    .overflow_hidden()
                    .bg(rgb(terminal::PAPER))
                    .opacity(self.visible)
                    .occlude()
                    .child(
                        div()
                            .absolute()
                            .left(px(-dx))
                            .top(px(-dy))
                            .w(px(w))
                            .h(px(h))
                            .child(pane),
                    ),
            )
            .into_any_element()
    }
}

impl Desktop {
    pub(super) fn advance_split(&mut self, w: &Window) {
        let Some(motion) = &mut self.split_motion else {
            return;
        };
        let t = motion.started.elapsed().div_duration_f32(SPLIT_DURATION);
        if !self.settings.split_animation
            || t >= 1.
            || motion.tab != self.tabs[self.tab].key
            || matches!(self.drag, Some(Drag::Divider { .. } | Drag::Sidebar(_)))
        {
            self.split_motion = None;
            return;
        }
        motion.visible = match motion.closing {
            Some((_, from)) => from * (1. - t * t * (3. - 2. * t)),
            None => progress(t),
        };
        w.request_animation_frame();
    }

    pub(super) fn paint_tree(
        &self,
        node: &Node,
        path: Vec<bool>,
        width: f32,
        height: f32,
        dividers: Edges<bool>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(motion) = &self.split_motion
            && motion.slot.path == path
        {
            let axis = motion.slot.vertical;
            if let Some((snapshot, _)) = &motion.closing {
                let base = self.paint_node(node, path, width, height, dividers, cx);
                let pane = terminal::FrozenPane::element(snapshot.clone(), motion.scale());
                return motion.layer(base, pane.into_any_element(), width, height);
            }
            if let Node::Split { left, right, .. } = node {
                let before = motion.slot.before;
                let (new, old) = if before { (left, right) } else { (right, left) };
                if matches!(new.as_ref(), Node::Leaf(v) if v.entity_id() == motion.pane) {
                    let mut edges = dividers;
                    match (axis, before) {
                        (true, true) => edges.right = true,
                        (true, false) => edges.left = true,
                        (false, true) => edges.bottom = true,
                        (false, false) => edges.top = true,
                    }
                    let base = self.paint_node(old, path.clone(), width, height, dividers, cx);
                    let pane = self.paint_node(new, path, width, height, edges, cx);
                    return motion.layer(base, pane, width, height);
                }
            }
        }
        self.paint_node(node, path, width, height, dividers, cx)
    }

    fn paint_node(
        &self,
        node: &Node,
        path: Vec<bool>,
        width: f32,
        height: f32,
        dividers: Edges<bool>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            Node::Leaf(v) => {
                let insets = self.settings.pane_insets(dividers);
                let scale = self
                    .split_motion
                    .as_ref()
                    .filter(|motion| motion.pane == v.entity_id() && motion.closing.is_none())
                    .map_or(1., SplitMotion::scale);
                if v.read(cx).insets != insets || v.read(cx).presentation_scale != scale {
                    v.update(cx, |pane, _| {
                        pane.insets = insets;
                        pane.presentation_scale = scale;
                    });
                }
                div()
                    .relative()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child(v.clone())
                    .into_any_element()
            }
            Node::Split {
                vertical,
                fraction,
                left,
                right,
            } => {
                let axis = *vertical;
                let frac = *fraction;
                let span = ((if axis { width } else { height }) - SEPARATOR).max(0.);
                let a = span * frac;
                let b = span - a;
                let mut lp = path.clone();
                lp.push(false);
                let mut rp = path.clone();
                rp.push(true);
                let (mut first_edges, mut second_edges) = (dividers, dividers);
                if axis {
                    first_edges.right = true;
                    second_edges.left = true;
                } else {
                    first_edges.bottom = true;
                    second_edges.top = true;
                }
                let first = self.paint_tree(
                    left,
                    lp,
                    if axis { a } else { width },
                    if axis { height } else { a },
                    first_edges,
                    cx,
                );
                let second = self.paint_tree(
                    right,
                    rp,
                    if axis { b } else { width },
                    if axis { height } else { b },
                    second_edges,
                    cx,
                );
                let divider = div()
                    .id(("divider", right.leaves()[0].entity_id()))
                    .absolute()
                    .occlude()
                    .cursor(divider_cursor(axis))
                    .map(|d| {
                        if axis {
                            d.left(px(a - 3.)).top_0().w(px(7.)).h_full()
                        } else {
                            d.top(px(a - 3.)).left_0().h(px(7.)).w_full()
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                            s.drag = Some(Drag::Divider {
                                path: path.clone(),
                                vertical: axis,
                                initial: frac,
                                span,
                                at: f32::from(if axis { e.position.x } else { e.position.y }),
                            });
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    );
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .when(!axis, |d| d.flex_col())
                    .child(
                        div()
                            .flex_shrink_0()
                            .map(|d| {
                                if axis {
                                    d.h_full().w(px(a))
                                } else {
                                    d.w_full().h(px(a))
                                }
                            })
                            .child(first),
                    )
                    .child(div().flex_shrink_0().bg(rgb(0x504945)).map(|d| {
                        if axis {
                            d.w(px(SEPARATOR)).h_full()
                        } else {
                            d.h(px(SEPARATOR)).w_full()
                        }
                    }))
                    .child(div().flex_1().min_w_0().min_h_0().size_full().child(second))
                    .child(divider)
                    .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SEPARATOR, Slot, progress, slot};
    use pico_core::splits::Node::Leaf;

    #[test]
    fn motion_matches_only_the_changed_parent() {
        let mut tree = Leaf(1);
        assert_eq!(slot(&tree, &1), None);
        tree.split(&1, &2, true);
        tree.split_at(&2, &3, false, true, 0.25);
        assert_eq!(
            slot(&tree, &3),
            Some(Slot {
                path: vec![true],
                vertical: false,
                before: true,
                share: 0.25
            })
        );
        assert_eq!(slot(&tree, &2).unwrap().share, 0.75);
        tree.remove(&3);
        assert_eq!(slot(&tree, &3), None);
        assert_eq!(
            slot(&tree, &2),
            Some(Slot {
                path: vec![],
                vertical: true,
                before: false,
                share: 0.5
            })
        );
    }

    #[test]
    fn pop_stays_centered_as_the_seam_moves() {
        let extent = 800. + SEPARATOR;
        for before in [true, false] {
            let mut tree = Leaf(1);
            tree.split_at(&1, &2, true, before, 0.25);
            let motion = slot(&tree, &2).unwrap();
            let mut previous = 0.;
            for i in 0..=100 {
                let t = progress(i as f32 / 100.);
                assert!((previous..=1.).contains(&t));
                previous = t;
                let (span, start, _) = motion.positions(extent, t);
                assert_eq!(span, 200.);
                assert_eq!(start, if before { 0. } else { extent - 200. });
            }
            let (_, _, line) = motion.positions(extent, progress(0.));
            assert_eq!(line, if before { -SEPARATOR } else { extent });
            let (_, _, line) = motion.positions(extent, progress(1.));
            assert_eq!(line, if before { 200. } else { 600. });
        }
    }
}
