//! Invisible handles over the frame. Their bounds drive both GPUI's
//! pointer shape and the compositor's native interactive resize.
use super::*;

fn cursor(edge: ResizeEdge) -> CursorStyle {
    use ResizeEdge::*;
    match edge {
        Top | Bottom => CursorStyle::ResizeUpDown,
        Left | Right => CursorStyle::ResizeLeftRight,
        TopLeft | BottomRight => CursorStyle::ResizeUpLeftDownRight,
        TopRight | BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

fn zones(viewport: Size<Pixels>, inset: f32) -> [(ResizeEdge, Bounds<Pixels>); 12] {
    use ResizeEdge::*;
    // Take at most two pixels inside the visible surface. Extend into the
    // Wayland shadow, but don't make the entire shadow a resize handle.
    let outside = inset.min(6.);
    let l = inset - outside;
    let t = l;
    let r = f32::from(viewport.width) - l;
    let b = f32::from(viewport.height) - t;
    let grip = outside + 2.;
    let corner = outside + 12.;
    let rect = |x, y, w, h| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    // L-shaped corners leave the interior clear for the top row of
    // buttons, the scrollbar and the last line of terminal text.
    [
        (Top, rect(l + corner, t, r - l - 2. * corner, grip)),
        (
            Bottom,
            rect(l + corner, b - grip, r - l - 2. * corner, grip),
        ),
        (Left, rect(l, t + corner, grip, b - t - 2. * corner)),
        (Right, rect(r - grip, t + corner, grip, b - t - 2. * corner)),
        (TopLeft, rect(l, t, corner, grip)),
        (TopLeft, rect(l, t + grip, grip, corner - grip)),
        (TopRight, rect(r - corner, t, corner, grip)),
        (TopRight, rect(r - grip, t + grip, grip, corner - grip)),
        (BottomLeft, rect(l, b - grip, corner, grip)),
        (BottomLeft, rect(l, b - corner, grip, corner - grip)),
        (BottomRight, rect(r - corner, b - grip, corner, grip)),
        (BottomRight, rect(r - grip, b - corner, grip, corner - grip)),
    ]
}

pub(super) fn handles(viewport: Size<Pixels>, inset: f32) -> impl Iterator<Item = Div> {
    zones(viewport, inset)
        .into_iter()
        .map(move |(edge, bounds)| {
            div()
                .absolute()
                .top(bounds.origin.y)
                .left(bounds.origin.x)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .occlude()
                .cursor(cursor(edge))
                .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                    cx.stop_propagation();
                    w.start_window_resize(edge);
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn all_edges_and_corners_follow_the_visible_frame() {
        use ResizeEdge::*;
        for inset in [0., SHADOW_MARGIN] {
            let areas = zones(size(px(800. + 2. * inset), px(600. + 2. * inset)), inset);
            let hit = |x: f32, y: f32| {
                let p = point(px(x + inset), px(y + inset));
                areas
                    .iter()
                    .rev()
                    .find(|(_, rect)| rect.contains(&p))
                    .map(|(e, _)| *e)
            };
            for (x, y, edge) in [
                (1., 300., Left),
                (799., 300., Right),
                (400., 1., Top),
                (400., 599., Bottom),
                (1., 8., TopLeft),
                (792., 1., TopRight),
                (8., 599., BottomLeft),
                (799., 592., BottomRight),
            ] {
                assert_eq!(hit(x, y), Some(edge));
            }
            for (x, y) in [(8., 5.), (792., 5.), (3., 100.), (797., 597.), (400., 300.)] {
                assert_eq!(hit(x, y), None);
            }
            if inset > 0. {
                assert_eq!(hit(-4., 300.), Some(Left));
                assert_eq!(hit(-16., 300.), None);
            }
        }
        assert_eq!(cursor(TopLeft), CursorStyle::ResizeUpLeftDownRight);
        assert_eq!(cursor(BottomRight), cursor(TopLeft));
        assert_eq!(cursor(TopRight), CursorStyle::ResizeUpRightDownLeft);
        assert_eq!(cursor(BottomLeft), cursor(TopRight));
        assert_eq!(cursor(Left), CursorStyle::ResizeLeftRight);
        assert_eq!(cursor(Bottom), CursorStyle::ResizeUpDown);
    }
}
