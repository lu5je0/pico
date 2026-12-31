//! Render the workspace tree and its draggable dividers.
use super::*;

const SEPARATOR: f32 = if cfg!(target_os = "macos") { 0.5 } else { 1. };

pub(super) fn divider_cursor(vertical: bool) -> CursorStyle {
    if vertical {
        CursorStyle::ResizeLeftRight
    } else {
        CursorStyle::ResizeUpDown
    }
}

impl Desktop {
    pub(super) fn paint_tree(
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
                if v.read(cx).insets != insets {
                    v.update(cx, |pane, _| pane.insets = insets);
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
