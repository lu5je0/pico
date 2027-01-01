//! Change the active engine's internal ASCII mode. Never deactivate Fcitx or
//! select a different engine, so the user's language toggle still works.
use std::time::Duration;
use zbus::{Proxy, proxy::MethodFlags};

const SERVICE: &str = "org.fcitx.Fcitx5";

pub(super) async fn switch_english(still_focused: impl FnOnce() -> bool) -> anyhow::Result<()> {
    let bus = zbus::connection::Builder::session()?
        .method_timeout(Duration::from_millis(500))
        .build()
        .await?;
    let controller =
        Proxy::new(&bus, SERVICE, "/controller", "org.fcitx.Fcitx.Controller1").await?;
    let name: Option<String> = controller
        .call_with_flags("CurrentInputMethod", MethodFlags::NoAutoStart.into(), &())
        .await?;
    // Only talk to the interface of the current engine. An installed engine
    // can expose its D-Bus methods even while another engine is in use.
    let (path, interface) = match name.as_deref() {
        Some("rime") => ("/rime", "org.fcitx.Fcitx.Rime1"),
        Some("wetypex") => ("/wetypex", "org.fcitx.Fcitx.WeTypeX1"),
        Some(name) if name.starts_with("keyboard-") => return Ok(()),
        _ => anyhow::bail!("当前 Fcitx5 引擎没有受支持的中英文切换接口"),
    };
    let engine = Proxy::new(&bus, SERVICE, path, interface).await?;
    let ascii: bool = engine.call("IsAsciiMode", &()).await?;
    if !ascii && still_focused() {
        let () = engine.call("SetAsciiMode", &(true,)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Controller;

    #[zbus::interface(name = "org.fcitx.Fcitx.Controller1")]
    impl Controller {
        fn current_input_method(&self) -> &str {
            "wetypex"
        }
    }

    struct Engine(Arc<Mutex<Vec<bool>>>);

    #[zbus::interface(name = "org.fcitx.Fcitx.WeTypeX1")]
    impl Engine {
        fn is_ascii_mode(&self) -> bool {
            self.0.lock().unwrap().last() == Some(&true)
        }

        fn set_ascii_mode(&self, ascii: bool) {
            self.0.lock().unwrap().push(ascii);
        }
    }

    #[test]
    #[ignore = "Only run inside an isolated dbus-run-session with PICO_TEST_PRIVATE_BUS=1"]
    fn switch_only_the_focused_engine_once() {
        assert_eq!(std::env::var("PICO_TEST_PRIVATE_BUS").as_deref(), Ok("1"));
        futures_lite::future::block_on(async {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let _mock = zbus::connection::Builder::session()
                .unwrap()
                .name(SERVICE)
                .unwrap()
                .serve_at("/controller", Controller)
                .unwrap()
                .serve_at("/wetypex", Engine(calls.clone()))
                .unwrap()
                .build()
                .await
                .unwrap();
            switch_english(|| false).await.unwrap();
            assert!(calls.lock().unwrap().is_empty());
            switch_english(|| true).await.unwrap();
            switch_english(|| true).await.unwrap();
            assert_eq!(*calls.lock().unwrap(), [true]);
        });
    }
}
