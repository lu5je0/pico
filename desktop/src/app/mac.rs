//! All AppKit calls run on GPUI's main thread. Never retain the borrowed view.
use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::c_void;
unsafe extern "C" {
    fn pico_window_prepare();
    fn pico_window_style(view: *mut c_void, dx: f64, dy: f64);
    fn pico_window_resizing(view: *mut c_void) -> bool;
}
pub(crate) fn prepare() {
    unsafe { pico_window_prepare() }
}
fn view(w: &Window) -> Option<*mut c_void> {
    match HasWindowHandle::window_handle(w).ok()?.as_raw() {
        RawWindowHandle::AppKit(app) => Some(app.ns_view.as_ptr()),
        _ => None,
    }
}
pub(super) fn style(w: &Window, step: Option<(f32, f32)>) {
    if let Some(view) = view(w) {
        let (dx, dy) = step.unwrap_or((1., 1.));
        unsafe { pico_window_style(view, dx as f64, dy as f64) }
    }
}
pub(super) fn resizing(w: &Window) -> bool {
    view(w).is_some_and(|v| unsafe { pico_window_resizing(v) })
}
