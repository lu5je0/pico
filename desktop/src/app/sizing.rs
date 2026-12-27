//! Convert between window dimensions and an integral terminal grid. Use the
//! exact same physical cell metrics as the renderer, including fractional DPI.
use super::*;
use crate::terminal::geometry::cell_metrics;
use std::time::Duration;

pub(super) fn tiled(w: &Window) -> bool {
    w.is_maximized()
        || w.is_fullscreen()
        || matches!(w.window_decorations(),Decorations::Client{tiling,..} if tiling.top||tiling.bottom||tiling.left||tiling.right)
}

fn axis(n: f32, base: f32, cell: f32, minimum: f32, scale: f32) -> f32 {
    let count = ((n - base) / cell)
        .round()
        .max(((minimum - base) / cell).ceil())
        .max(1.);
    let raw = base + count * cell;
    // Never round away the final row. A macOS frame may end on a half point.
    if cfg!(target_os = "macos") {
        raw.ceil()
    } else {
        ((raw * scale).round() / scale).ceil()
    }
}

#[derive(Clone, Copy)]
pub(super) struct Steps {
    cell: (f32, f32),
    base: (f32, f32),
    scale: f32,
}
impl Steps {
    pub fn new(pt: f32, settings: &Settings, scale: f32, stroke: f32) -> Self {
        let (_, cw, ch) = cell_metrics(pt, scale);
        let safe = settings.safe_area;
        let both = 2. * (settings.padding + stroke);
        Self {
            cell: (cw, ch),
            base: (
                both + safe.left + safe.right,
                both + safe.top + safe.bottom + chrome::BAR_HEIGHT,
            ),
            scale,
        }
    }
    pub fn hints(self) -> (i32, i32, i32, i32) {
        let pixels = |d: f32| (d * self.scale).round() as i32;
        (
            pixels(self.cell.0),
            pixels(self.cell.1),
            pixels(self.base.0),
            pixels(self.base.1),
        )
    }
    #[cfg(target_os = "macos")]
    pub fn step(self) -> (f32, f32) {
        self.cell
    }
    pub fn nearest(self, sz: Size<Pixels>, inset: f32) -> Size<Pixels> {
        let extra = 2. * inset;
        size(
            px(extra
                + axis(
                    f32::from(sz.width) - extra,
                    self.base.0,
                    self.cell.0,
                    480. - extra,
                    self.scale,
                )),
            px(extra
                + axis(
                    f32::from(sz.height) - extra,
                    self.base.1,
                    self.cell.1,
                    360. - extra,
                    self.scale,
                )),
        )
    }
}

impl Desktop {
    pub(super) fn schedule_resize(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.resize_task = None;
        if !self.settings.step_resize || tiled(w) {
            return;
        }
        self.resized = true;
        // On Wayland only the compositor can choose the outer size. Keep
        // the spare pixels inside the transparent shadow margin.
        if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return;
        }
        let before = w.viewport_size();
        self.resize_task = Some(cx.spawn_in(w, async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(130))
                    .await;
                let busy = weak
                    .update_in(cx, |s, w, _| {
                        if !s.settings.step_resize || tiled(w) || w.viewport_size() != before {
                            return false;
                        }
                        #[cfg(target_os = "macos")]
                        if mac::resizing(w) {
                            return true;
                        }
                        let stroke = if cfg!(target_os = "linux") && s.settings.border {
                            1.
                        } else {
                            0.
                        };
                        let next = Steps::new(s.pt, &s.settings, w.scale_factor(), stroke)
                            .nearest(before, 0.);
                        if (next.width - before.width).abs() > px(0.75)
                            || (next.height - before.height).abs() > px(0.75)
                        {
                            w.resize(next);
                        }
                        false
                    })
                    .unwrap_or(false);
                if !busy {
                    break;
                }
            }
        }));
    }
}
#[cfg(test)]
mod tests {
    use super::{Steps, px, size};
    #[test]
    fn closest_grid_with_safe_insets_and_titlebar() {
        let steps = Steps {
            cell: (9., 19.5),
            base: (8., 34.),
            scale: 2.,
        };
        let next = steps.nearest(size(px(1024.), px(852.)), 0.);
        assert_eq!(next, size(px(1025.), px(853.)));
        assert_eq!(steps.nearest(next, 0.), next);
        assert_eq!(steps.hints(), (18, 39, 16, 68));
    }
    #[test]
    fn fractional_scale_stabilizes_after_one_adjustment() {
        let scale = 5. / 3.;
        let steps = Steps {
            cell: (17. / scale, 37. / scale),
            base: (2., 35.),
            scale,
        };
        for n in 480..1900 {
            let rounded = steps.nearest(size(px(n as f32), px(n as f32)), 0.);
            assert_eq!(steps.nearest(rounded, 0.), rounded);
        }
    }
}
