//! The VT borrows this adapter only during one synchronous feed. No system
//! clipboard access or window lookup on ordinary terminal output.
use super::*;
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
};

pub(super) trait TextClipboard {
    fn read(&mut self) -> Option<String>;
    fn write(&mut self, text: &str) -> bool;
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

impl TextClipboard for SystemClipboard<'_> {
    fn read(&mut self) -> Option<String> {
        if !self.active() {
            return None;
        }
        self.cx.read_from_clipboard()?.text()
    }
    fn write(&mut self, text: &str) -> bool {
        if !self.active() {
            return false;
        }
        self.cx
            .write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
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

// Mirrors PicoClipboard in shared/clipboard.h. Its pointers are borrowed by
// the C bridge only for the duration of paw_vt_write.
#[repr(C)]
pub(super) struct Callbacks {
    context: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, *mut *const u8, *mut usize) -> bool,
    write: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool,
}

pub(super) struct Bridge<'a> {
    clipboard: &'a mut dyn TextClipboard,
    // Own bytes until the synchronous libghostty reply has consumed them.
    text: String,
}

impl<'a> Bridge<'a> {
    pub(super) fn new(clipboard: &'a mut dyn TextClipboard) -> Self {
        Self {
            clipboard,
            text: String::new(),
        }
    }
    pub(super) fn callbacks(&mut self) -> Callbacks {
        Callbacks {
            context: std::ptr::from_mut(self).cast(),
            read,
            write,
        }
    }
}

unsafe extern "C" fn read(ctx: *mut c_void, data: *mut *const u8, len: *mut usize) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the synchronous caller lends the bridge and two output slots.
        let bridge = unsafe { &mut *ctx.cast::<Bridge<'_>>() };
        let Some(text) = bridge.clipboard.read() else {
            return false;
        };
        bridge.text = text;
        unsafe {
            *data = bridge.text.as_ptr();
            *len = bridge.text.len();
        }
        true
    }))
    .unwrap_or(false)
}

unsafe extern "C" fn write(ctx: *mut c_void, bytes: *const u8, len: usize) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: libghostty lends a byte slice for this callback, or null for clear.
        let bridge = unsafe { &mut *ctx.cast::<Bridge<'_>>() };
        let data = if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(bytes, len) }
        };
        std::str::from_utf8(data).is_ok_and(|text| bridge.clipboard.write(text))
    }))
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::{Terminal, TextClipboard};
    #[derive(Default)]
    struct Memory(String);
    impl TextClipboard for Memory {
        fn read(&mut self) -> Option<String> {
            Some(self.0.clone())
        }
        fn write(&mut self, text: &str) -> bool {
            self.0 = text.into();
            true
        }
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
