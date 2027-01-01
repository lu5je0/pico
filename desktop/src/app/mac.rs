//! All AppKit calls run on GPUI's main thread. Never retain the borrowed view.
use crate::terminal::OpenSessions;
use gpui::{
    App, Global, KeyBinding, Menu, MenuItem, Pixels, Point, PromptButton, PromptLevel, Window,
    point, px,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::c_void;

unsafe extern "C" {
    fn pico_window_prepare();
    fn pico_opening_display(view: *mut c_void, x: f64, y: f64) -> u32;
    fn pico_notify_prepare();
    fn pico_window_style(view: *mut c_void, dx: f64, dy: f64);
    fn pico_tab_controls(view: *mut c_void, left: f64, right: f64, height: f64, trailing: f64);
    fn pico_window_resizing(view: *mut c_void) -> bool;
    fn pico_tab_target(view: *mut c_void, x: *mut f64, y: *mut f64) -> isize;
    fn pico_window_number(view: *mut c_void) -> isize;
    fn pico_visible_area(display: u32, rect: *mut f64) -> bool;
    fn pico_tab_preview(title: *const std::ffi::c_char) -> *mut c_void;
    fn pico_move_preview(preview: *mut c_void, view: *mut c_void, x: f64, y: f64);
    fn pico_close_preview(preview: *mut c_void);
}

gpui::actions!(pico, [ConfirmQuit, MinimizeWindow]);

#[derive(Default)]
struct QuitPrompt(bool);
impl Global for QuitPrompt {}

pub(crate) fn install_menu(cx: &mut App) {
    use super::global_menu::MENUS;
    let mut keys = vec![
        KeyBinding::new("cmd-q", ConfirmQuit, None),
        KeyBinding::new("cmd-m", MinimizeWindow, None),
    ];
    let menus = MENUS
        .iter()
        .map(|(name, entries)| Menu {
            name: (*name).into(),
            items: entries
                .iter()
                .map(|item| match item {
                    None => MenuItem::separator(),
                    Some(entry) => {
                        keys.push(KeyBinding::new(entry.key, entry.command, None));
                        MenuItem::action(entry.label, entry.command)
                    }
                })
                .collect(),
        })
        .collect();
    cx.bind_keys(keys);
    cx.set_menus(menus);
}

pub(super) fn minimize_window(_: &MinimizeWindow, w: &mut Window, _: &mut App) {
    w.minimize_window();
}

pub(super) fn confirm_quit(_: &ConfirmQuit, w: &mut Window, cx: &mut App) {
    if cx.default_global::<QuitPrompt>().0 {
        return;
    }
    cx.global_mut::<QuitPrompt>().0 = true;
    let answer = w.prompt(
        PromptLevel::Info,
        "退出 pico？",
        Some("将关闭所有窗口。持久化会话会在后台继续运行，未持久化的终端将断开。"),
        &[PromptButton::ok("退出"), PromptButton::cancel("取消")],
        cx,
    );
    cx.spawn(async move |cx| {
        let confirmed = matches!(answer.await, Ok(0));
        let _ = cx.update(|cx| {
            cx.global_mut::<QuitPrompt>().0 = false;
            if confirmed {
                OpenSessions::detach_on_quit(cx);
                cx.quit();
            }
        });
    })
    .detach();
}

pub(crate) fn prepare() {
    unsafe {
        pico_window_prepare();
        pico_notify_prepare();
    }
}
fn view(w: &Window) -> Option<*mut c_void> {
    match HasWindowHandle::window_handle(w).ok()?.as_raw() {
        RawWindowHandle::AppKit(app) => Some(app.ns_view.as_ptr()),
        _ => None,
    }
}
// With no drag, use the pointer at launch. For a drop capture the actual
// release location before the asynchronous handoff can move the pointer.
pub(super) fn pointer_display(
    drop: Option<(&Window, Point<Pixels>)>,
    cx: &App,
) -> Option<gpui::DisplayId> {
    let (view, x, y) = match drop {
        Some((w, p)) => (view(w)?, p.x.to_f64(), p.y.to_f64()),
        None => (std::ptr::null_mut(), 0., 0.),
    };
    let number = unsafe { pico_opening_display(view, x, y) };
    cx.displays()
        .into_iter()
        .map(|d| d.id())
        .find(|id| u32::from(*id) == number)
}

pub(super) fn style(w: &Window, step: Option<(f32, f32)>) {
    if let Some(view) = view(w) {
        let (dx, dy) = step.unwrap_or((1., 1.));
        unsafe { pico_window_style(view, dx as f64, dy as f64) }
    }
}
pub(super) fn tab_controls(w: &Window, left: f32, right: f32, height: f32, trailing: f32) {
    if let Some(view) = view(w) {
        unsafe {
            pico_tab_controls(
                view,
                left.into(),
                right.into(),
                height.into(),
                trailing.into(),
            )
        }
    }
}

pub(super) fn resizing(w: &Window) -> bool {
    view(w).is_some_and(|v| unsafe { pico_window_resizing(v) })
}

pub(super) fn target(w: &Window, pos: Point<Pixels>) -> Option<(isize, Point<Pixels>)> {
    let (mut x, mut y) = (pos.x.to_f64(), pos.y.to_f64());
    let id = unsafe { pico_tab_target(view(w)?, &mut x, &mut y) };
    (id > 0).then_some((id, point(px(x as f32), px(y as f32))))
}

pub(super) fn window_number(w: &Window) -> Option<isize> {
    Some(unsafe { pico_window_number(view(w)?) })
}

pub(super) fn visible_area(display: gpui::DisplayId) -> Option<gpui::Bounds<Pixels>> {
    let mut rect = [0.; 4];
    // SAFETY: AppKit writes four doubles synchronously on the UI thread.
    unsafe { pico_visible_area(display.into(), rect.as_mut_ptr()) }.then(|| {
        let [x, y, width, height] = rect.map(|v| px(v as f32));
        gpui::Bounds::new(point(x, y), gpui::size(width, height))
    })
}

pub(super) struct TabPreview(*mut c_void);
impl TabPreview {
    pub fn new(title: &str) -> Self {
        let title = std::ffi::CString::new(title.replace('\0', "")).unwrap();
        Self(unsafe { pico_tab_preview(title.as_ptr()) })
    }
    pub fn move_to(&self, w: &Window, pos: Point<Pixels>) {
        if let Some(view) = view(w) {
            unsafe { pico_move_preview(self.0, view, pos.x.to_f64(), pos.y.to_f64()) }
        }
    }
}
impl Drop for TabPreview {
    fn drop(&mut self) {
        unsafe { pico_close_preview(self.0) }
    }
}
