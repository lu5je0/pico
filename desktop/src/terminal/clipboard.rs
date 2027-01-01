//! The VT borrows this adapter only during one synchronous feed. No system
//! clipboard access or window lookup on ordinary terminal output.
use super::*;
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasteSource {
    System,
    Primary,
}

impl PasteSource {
    pub(crate) fn read(self, cx: &App) -> Option<ClipboardItem> {
        #[cfg(target_os = "linux")]
        if self == Self::Primary {
            return cx.read_from_primary();
        }
        cx.read_from_clipboard()
    }
}

pub(super) trait ClipboardAccess {
    fn read(&mut self, primary: bool) -> Option<ClipboardItem>;
    fn write(&mut self, primary: bool, item: ClipboardItem) -> bool;
}

pub(super) fn mime(entry: &ClipboardEntry) -> &'static str {
    match entry {
        ClipboardEntry::String(_) => "text/plain",
        ClipboardEntry::Image(image) => image.format.mime_type(),
    }
}

struct SystemClipboard<'a> {
    cx: &'a mut App,
    window: AnyWindowHandle,
    focus: &'a FocusHandle,
}

impl SystemClipboard<'_> {
    fn active(&mut self) -> bool {
        self.window
            .update(self.cx, |_, w, _| {
                w.is_window_active() && self.focus.is_focused(w)
            })
            .unwrap_or(false)
    }
}

impl ClipboardAccess for SystemClipboard<'_> {
    fn read(&mut self, primary: bool) -> Option<ClipboardItem> {
        if !self.active() {
            return None;
        }
        #[cfg(target_os = "linux")]
        if primary {
            return Some(
                self.cx
                    .read_from_primary()
                    .unwrap_or_else(|| ClipboardItem::new_string(String::new())),
            );
        }
        let _ = primary;
        Some(
            self.cx
                .read_from_clipboard()
                .unwrap_or_else(|| ClipboardItem::new_string(String::new())),
        )
    }
    fn write(&mut self, primary: bool, item: ClipboardItem) -> bool {
        if !self.active() {
            return false;
        }
        #[cfg(target_os = "linux")]
        if primary {
            self.cx.write_to_primary(item);
            return true;
        }
        let _ = primary;
        self.cx.write_to_clipboard(item);
        true
    }
}

impl Pane {
    pub(super) fn feed_terminal(&mut self, bytes: &[u8], cx: &mut App) -> Vec<u8> {
        let Some(window) = self.owner_window.filter(|_| !self.previewing()) else {
            return self.vt.write(bytes);
        };
        let mut clipboard = SystemClipboard {
            cx,
            window,
            focus: &self.focus,
        };
        self.vt.write_with_clipboard(bytes, &mut clipboard)
    }
}

// Frozen libghostty GhosttyString / GhosttyClipboardContent layout.
#[repr(C)]
struct Bytes {
    ptr: *const u8,
    len: usize,
}
impl Bytes {
    fn new(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
    unsafe fn slice(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }
}
#[repr(C)]
struct Content {
    mime: Bytes,
    data: Bytes,
}

// Mirrors PicoClipboard in shared/clipboard.h.
#[repr(C)]
pub(super) struct Callbacks {
    context: *mut c_void,
    read: Option<unsafe extern "C" fn(*mut c_void, *mut *const u8, *mut usize) -> bool>,
    write: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool>,
    get: unsafe extern "C" fn(*mut c_void, bool, *mut Content) -> bool,
    put: unsafe extern "C" fn(*mut c_void, bool, *const Content, usize) -> bool,
    primary: bool,
}

pub(super) struct Bridge<'a> {
    clipboard: &'a mut dyn ClipboardAccess,
    // Own bytes until libghostty consumes the synchronous reply.
    item: Option<ClipboardItem>,
}

impl<'a> Bridge<'a> {
    pub(super) fn new(clipboard: &'a mut dyn ClipboardAccess) -> Self {
        Self {
            clipboard,
            item: None,
        }
    }
    pub(super) fn callbacks(&mut self) -> Callbacks {
        Callbacks {
            context: std::ptr::from_mut(self).cast(),
            read: None,
            write: None,
            get,
            put,
            primary: cfg!(target_os = "linux"),
        }
    }
}

unsafe extern "C" fn get(ctx: *mut c_void, primary: bool, out: *mut Content) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: paw_vt_write lends the bridge and output slot synchronously.
        let bridge = unsafe { &mut *ctx.cast::<Bridge<'_>>() };
        bridge.item = bridge.clipboard.read(primary);
        let Some(item) = bridge.item.as_ref() else {
            return false;
        };
        let (name, bytes): (&str, &[u8]) = match item.entries().first() {
            Some(entry @ ClipboardEntry::Image(image)) => (mime(entry), &image.bytes),
            Some(ClipboardEntry::String(text)) if !text.text().is_empty() => {
                ("text/plain", text.text().as_bytes())
            }
            _ => ("", &[]),
        };
        unsafe {
            *out = Content {
                mime: Bytes::new(name.as_bytes()),
                data: Bytes::new(bytes),
            };
        }
        true
    }))
    .unwrap_or(false)
}

unsafe extern "C" fn put(ctx: *mut c_void, primary: bool, items: *const Content, n: usize) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: libghostty lends the decoded representations for this call.
        let bridge = unsafe { &mut *ctx.cast::<Bridge<'_>>() };
        if n == 0 {
            return bridge
                .clipboard
                .write(primary, ClipboardItem::new_string(String::new()));
        }
        let items = unsafe { std::slice::from_raw_parts(items, n) };
        for item in items {
            let Ok(name) = std::str::from_utf8(unsafe { item.mime.slice() }) else {
                continue;
            };
            let data = unsafe { item.data.slice() };
            if data.len() > 64 << 20 {
                return false;
            }
            if name == "text/plain" || name.eq_ignore_ascii_case("text/plain;charset=utf-8") {
                let Ok(text) = std::str::from_utf8(data) else {
                    return false;
                };
                return bridge
                    .clipboard
                    .write(primary, ClipboardItem::new_string(text.into()));
            }
            if !primary && let Some(format) = gpui::ImageFormat::from_mime_type(name) {
                if format == gpui::ImageFormat::Svg
                    || !::image::guess_format(data)
                        .is_ok_and(|f| f.to_mime_type() == format.mime_type())
                {
                    return false;
                }
                return bridge
                    .clipboard
                    .write(false, gpui::Image::from_bytes(format, data.to_vec()).into());
            }
        }
        false
    }))
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::{ClipboardAccess, ClipboardItem, Terminal};
    #[derive(Default)]
    struct Memory(String);
    impl ClipboardAccess for Memory {
        fn read(&mut self, _: bool) -> Option<ClipboardItem> {
            Some(ClipboardItem::new_string(self.0.clone()))
        }
        fn write(&mut self, primary: bool, item: ClipboardItem) -> bool {
            if primary {
                return false;
            }
            self.0 = item.text().unwrap();
            true
        }
    }
    #[test]
    fn osc5522_text() {
        let mut vt = Terminal::new(80, 24);
        let mut clip = Memory::default();
        let write = concat!(
            "\x1b]5522;type=write:id=ab1\x1b\\",
            "\x1b]5522;type=wdata:mime=dGV4dC9wbGFpbg==;5L2g5aW9\x1b\\",
            "\x1b]5522;type=wdata\x1b\\",
        )
        .as_bytes();
        let mut reply = Vec::new();
        for chunk in write.chunks(3) {
            reply.extend(vt.write_with_clipboard(chunk, &mut clip));
        }
        let status = String::from_utf8(reply).unwrap();
        assert!(
            status.contains("status=DONE") && status.contains("id=ab1"),
            "{status:?}"
        );
        assert_eq!(clip.0, "你好");
        let list = vt.write_with_clipboard(b"\x1b]5522;type=read;Lg==\x1b\\", &mut clip);
        let list = String::from_utf8(list).unwrap();
        assert!(list.contains("mime=Lg==;dGV4dC9wbGFpbgo="), "{list:?}");
        let reply =
            vt.write_with_clipboard(b"\x1b]5522;type=read;dGV4dC9wbGFpbg==\x1b\\", &mut clip);
        assert!(String::from_utf8(reply).unwrap().contains("5L2g5aW9"));
        vt.write(b"\x1b[?5522h");
        assert!(vt.mode(5522));
        let event = String::from_utf8(vt.paste_event("image/png", false)).unwrap();
        assert!(event.contains("aW1hZ2UvcG5n"), "{event:?}");
        assert!(!event.contains("loc=p"), "{event:?}");
        let primary = String::from_utf8(vt.paste_event("text/plain", true)).unwrap();
        assert!(primary.contains("loc=p"), "{primary:?}");
    }

    #[test]
    fn osc5522_denies_inactive_and_keeps_previous_clipboard_on_bad_data() {
        let mut vt = Terminal::new(80, 24);
        let request = b"\x1b]5522;type=read;aW1hZ2UvcG5n\x1b\\";
        let denied = vt.write(request);
        assert!(String::from_utf8_lossy(&denied).contains("status=EPERM"));
        let mut clip = Memory("kept".into());
        let reply = vt.write_with_clipboard(request, &mut clip);
        assert!(!String::from_utf8_lossy(&reply).contains("status=DATA"));
        let invalid = concat!(
            "\x1b]5522;type=write\x1b\\",
            "\x1b]5522;type=wdata:mime=dGV4dC9wbGFpbg==;!bad\x1b\\",
            "\x1b]5522;type=wdata\x1b\\",
        );
        let reply = vt.write_with_clipboard(invalid.as_bytes(), &mut clip);
        assert!(String::from_utf8_lossy(&reply).contains("status=EINVAL"));
        assert_eq!(clip.0, "kept");
    }

    #[test]
    fn osc5522_binary_chunking_and_filtering() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        struct Images(Option<ClipboardItem>);
        impl ClipboardAccess for Images {
            fn read(&mut self, _: bool) -> Option<ClipboardItem> {
                self.0.clone()
            }
            fn write(&mut self, _: bool, item: ClipboardItem) -> bool {
                self.0 = Some(item);
                true
            }
        }
        let mut vt = Terminal::new(80, 24);
        let mut clip = Images(None);
        let mut payload = b"\x89PNG\r\n\x1a\n".to_vec();
        payload.resize(1024 * 1024 + 17, 0x81);
        vt.write_with_clipboard(b"\x1b]5522;type=write\x1b\\", &mut clip);
        for chunk in STANDARD.encode(&payload).as_bytes().chunks(4096) {
            let packet = [
                b"\x1b]5522;type=wdata:mime=aW1hZ2UvcG5n;".as_slice(),
                chunk,
                b"\x1b\\",
            ]
            .concat();
            let reply = vt.write_with_clipboard(&packet, &mut clip);
            assert!(reply.is_empty(), "{reply:?}");
        }
        let reply = vt.write_with_clipboard(b"\x1b]5522;type=wdata\x1b\\", &mut clip);
        assert!(
            String::from_utf8_lossy(&reply).contains("status=DONE"),
            "{reply:?}"
        );
        assert_eq!(
            vt.write_with_clipboard(b"\x1b]52;c;?\x07", &mut clip),
            b"\x1b]52;c;\x07"
        );
        let reply = vt.write_with_clipboard(b"\x1b]5522;type=read;aW1hZ2UvcG5n\x1b\\", &mut clip);
        let reply = String::from_utf8(reply).unwrap();
        assert!(reply.ends_with("status=DONE\x1b\\"));
        let mut bytes = Vec::new();
        for data in reply.split("\x1b\\").filter(|s| s.contains("status=DATA")) {
            let chunk = STANDARD.decode(data.rsplit_once(';').unwrap().1).unwrap();
            assert!(chunk.len() <= 4096);
            bytes.extend(chunk);
        }
        assert_eq!(bytes.len(), payload.len());
        assert!(bytes == payload);
    }

    #[test]
    fn osc52_round_trip_split_unicode_and_clear() {
        let mut vt = Terminal::new(80, 24);
        let mut clip = Memory::default();
        for byte in b"\x1b]52;c;5L2g5aW9\x1b\\" {
            assert!(vt.write_with_clipboard(&[*byte], &mut clip).is_empty());
        }
        assert_eq!(clip.0, "你好");
        let out = vt.write_with_clipboard(b"\x1b]52;;?\x07\x1b]52;c;?\x1b\\", &mut clip);
        assert_eq!(out, b"\x1b]52;c;5L2g5aW9\x07\x1b]52;c;5L2g5aW9\x1b\\");
        vt.write_with_clipboard(b"\x1b]52;c;\x07", &mut clip);
        assert!(clip.0.is_empty());
    }

    #[test]
    fn osc52_does_not_leak_between_writes() {
        let mut vt = Terminal::new(80, 24);
        let mut clip = Memory("local".into());
        vt.write_with_clipboard(b"\x1b]52;p;YQ==\x07\x1b]52;c;!\x07", &mut clip);
        assert_eq!(clip.0, "local");
        assert_eq!(
            vt.write(b"\x1b]52;c;Yg==\x07\x1b]52;c;?\x07"),
            b"\x1b]52;c;\x07"
        );
        assert_eq!(clip.0, "local");
        let out = vt.write_with_clipboard(b"\x1b]52;c;YQ==\x07\x1b]52;c;?\x07\x1b[5n", &mut clip);
        assert_eq!(out, b"\x1b]52;c;YQ==\x07\x1b[0n");
    }
}
