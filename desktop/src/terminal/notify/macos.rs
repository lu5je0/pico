use super::{Event, Request};
use async_channel::{Receiver, Sender};
use std::{
    ffi::{CString, c_char},
    sync::OnceLock,
};

static EVENTS: OnceLock<Sender<Event>> = OnceLock::new();
unsafe extern "C" {
    fn pico_notify_show(key: u64, title: *const c_char, body: *const c_char, silent: bool);
    fn pico_notify_close(key: u64);
}

#[unsafe(no_mangle)]
extern "C" fn pico_notify_result(key: u64, activated: bool) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.try_send(if activated {
            Event::Activated(key)
        } else {
            Event::Closed(key)
        });
    }
}

pub(super) fn install(rx: Receiver<Request>, tx: Sender<Event>, cx: &mut gpui::App) {
    let _ = EVENTS.set(tx);
    cx.spawn(async move |_| {
        while let Ok(request) = rx.recv().await {
            match request {
                Request::Show(key, msg) => {
                    let (Ok(title), Ok(body)) = (CString::new(msg.title), CString::new(msg.body))
                    else {
                        continue;
                    };
                    // The bridge copies both strings on the main thread before returning.
                    unsafe {
                        pico_notify_show(key, title.as_ptr(), body.as_ptr(), msg.silent);
                    }
                }
                Request::Close(key) => unsafe { pico_notify_close(key) },
            }
        }
    })
    .detach();
}
