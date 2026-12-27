//! JNI calls this adapter while holding the owning Java session's monitor.
//! All callbacks are synchronous. Buffers (including the upload destination)
//! are borrowed for the duration of one callback and must never be retained.
use super::*;
use std::{ffi::c_void, ptr, slice};

type Callback = unsafe extern "C" fn(
    context: *mut c_void,
    kind: i32,
    input: *const u8,
    output: *mut u8,
    len: usize,
    done: u64,
    total: u64,
) -> i32;

struct Adapter {
    context: *mut c_void,
    callback: Callback,
}

impl Adapter {
    fn event(&mut self, kind: i32, data: &[u8], done: u64, total: u64) -> Result<()> {
        // SAFETY: the JNI frame owns the context until this call returns.
        let result = unsafe {
            (self.callback)(
                self.context,
                kind,
                data.as_ptr(),
                ptr::null_mut(),
                data.len(),
                done,
                total,
            )
        };
        if result < 0 { Err(IO) } else { Ok(()) }
    }
}

// Event codes mirror Trzsz.Session.onEvent. Only a read callback can write.
impl Host for Adapter {
    fn read(&mut self, dst: &mut [u8]) -> Result<usize> {
        // SAFETY: the callback is passed the exact size of this writable slice.
        let n = unsafe {
            (self.callback)(
                self.context,
                1,
                ptr::null(),
                dst.as_mut_ptr(),
                dst.len(),
                0,
                0,
            )
        };
        if n <= 0 || n as usize > dst.len() {
            return Err("上传文件长度与声明不符");
        }
        Ok(n as usize)
    }
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.event(2, bytes, 0, 0)
    }
    fn commit(&mut self, _upload: bool) -> Result<()> {
        self.event(3, &[], 0, 0)
    }
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.event(4, bytes, 0, 0)
    }
    fn progress(&mut self, _upload: bool, _name: &str, done: u64, total: u64) -> Result<()> {
        self.event(5, &[], done, total)
    }
    fn pick(&mut self, _upload: bool, name: &str, total: u64) -> Result<()> {
        self.event(6, name.as_bytes(), 0, total)
    }
    fn terminal(&mut self, bytes: &[u8]) -> Result<()> {
        self.event(8, bytes, 0, 0)
    }
}

#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn pico_trzsz_marker(
    input: *const u8,
    len: usize,
    out: *mut u8,
    cap: usize,
) -> usize {
    if input.is_null() || out.is_null() || len >= MAX_MARK {
        return 0;
    }
    // SAFETY: JNI passes a checked slice and independent stack output buffer.
    let Some(trigger) = marker(unsafe { slice::from_raw_parts(input, len) }) else {
        return 0;
    };
    let id = trigger.id.as_deref().unwrap_or("").as_bytes();
    if cap < 2 + id.len() {
        return 0;
    }
    unsafe {
        *out = trigger.mode;
        *out.add(1) = u8::from(trigger.windows);
        ptr::copy_nonoverlapping(id.as_ptr(), out.add(2), id.len());
    }
    2 + id.len()
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn pico_trzsz_new(mode: u8, windows: bool) -> *mut Protocol {
    Box::into_raw(Box::new(Protocol::new(mode, windows)))
}

#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn pico_trzsz_free(handle: *mut Protocol) {
    if !handle.is_null() {
        // SAFETY: Java frees the handle exactly once after its final step.
        drop(unsafe { Box::from_raw(handle) });
    }
}

/// Returns 0 while active, 1 on success, -2 on peer termination, -1 on error.
/// SAFETY: Java serializes calls and does not re-enter the protocol from a callback.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn pico_trzsz_step(
    handle: *mut Protocol,
    action: i32,
    input: *const u8,
    len: usize,
    total: u64,
    context: *mut c_void,
    callback: Callback,
) -> i32 {
    if handle.is_null() || (len != 0 && input.is_null()) || len > ENCODED {
        return -1;
    }
    let protocol = unsafe { &mut *handle };
    let bytes = if len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(input, len) }
    };
    let mut host = Adapter { context, callback };
    let result = match action {
        0 => protocol.start(&mut host).map(|_| false),
        1 => std::str::from_utf8(bytes)
            .map_err(|_| BAD)
            .and_then(|name| protocol.selected(name, total, &mut host))
            .map(|_| false),
        2 | 3 => protocol.push(bytes, action == 3, &mut host),
        4 | 5 => protocol.finish(action == 4, &mut host).map(|_| false),
        _ => Err(BAD),
    };
    match result {
        Ok(done) => i32::from(done),
        Err(message) => {
            let _ = host.event(7, message.as_bytes(), 0, 0);
            if message == REMOTE_END { -2 } else { -1 }
        }
    }
}
