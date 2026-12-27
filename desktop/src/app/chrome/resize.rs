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

type Hints = Option<(i32, i32, i32, i32)>;

pub(super) fn handles(
    viewport: Size<Pixels>,
    inset: f32,
    hints: Hints,
) -> impl Iterator<Item = Div> {
    #[cfg(not(target_os = "linux"))]
    let _ = hints;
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
                    #[cfg(target_os = "linux")]
                    if gpui::guess_compositor() == "X11" {
                        // Window managers read WM_NORMAL_HINTS at drag start.
                        // Missing hints must never prevent native resizing.
                        let _ = x11::apply(w, hints);
                    }
                    w.start_window_resize(edge);
                })
        })
}

#[cfg(target_os = "linux")]
mod x11 {
    use super::Hints;
    use x11rb::{
        connection::Connection,
        properties::{WmClass, WmSizeHints},
        protocol::xproto::{AtomEnum, ConnectionExt},
    };

    fn update(size: &mut WmSizeHints, hints: Hints) {
        let grid = hints.filter(|&(cw, ch, _, _)| cw > 0 && ch > 0);
        size.size_increment = grid.map(|(cw, ch, _, _)| (cw, ch));
        size.base_size = grid.map(|(_, _, x, y)| (x.max(0), y.max(0)));
    }

    pub(super) fn apply(window: &gpui::Window, hints: Hints) -> anyhow::Result<()> {
        // GPUI 0.2.2's X11 raw handle is unimplemented. Walk only the
        // pointer's ancestor chain, including a possible WM frame.
        let (conn, screen) = x11rb::connect(None)?;
        let pid_atom = conn.intern_atom(true, b"_NET_WM_PID")?.reply()?.atom;
        let mut id = conn.setup().roots[screen].root;
        let expected = window.viewport_size();
        let scale = window.scale_factor();
        for _ in 0..12 {
            id = conn.query_pointer(id)?.reply()?.child;
            if id == 0 {
                break;
            }
            let pid = conn
                .get_property(false, id, pid_atom, AtomEnum::CARDINAL, 0, 1)?
                .reply()?;
            if pid.value32().and_then(|mut p| p.next()) != Some(std::process::id())
                || !WmClass::get(&conn, id)?
                    .reply()?
                    .is_some_and(|v| v.class() == b"io.pico.desktop")
            {
                continue;
            }
            let g = conn.get_geometry(id)?.reply()?;
            if (f32::from(expected.width) * scale - g.width as f32).abs() > 1.
                || (f32::from(expected.height) * scale - g.height as f32).abs() > 1.
            {
                break;
            }
            let mut size = WmSizeHints::get_normal_hints(&conn, id)?
                .reply()?
                .unwrap_or_default();
            update(&mut size, hints);
            size.set_normal_hints(&conn, id)?.check()?;
            break;
        }
        Ok(())
    }

    #[test]
    fn increments_preserve_gpui_limits_and_can_be_removed() {
        let mut size = WmSizeHints::new();
        size.min_size = Some((480, 360));
        update(&mut size, Some((17, 37, 9, 64)));
        assert_eq!(size.size_increment, Some((17, 37)));
        assert_eq!(size.base_size, Some((9, 64)));
        update(&mut size, None);
        assert_eq!(size.size_increment, None);
        assert_eq!(size.base_size, None);
        assert_eq!(size.min_size, Some((480, 360)));
    }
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
