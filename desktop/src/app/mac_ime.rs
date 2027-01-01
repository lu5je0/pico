//! TextInputSources must run on the main thread of a UI app. Use the same
//! executable in a short-lived, non-UI process so a slow TIS call cannot stall GPUI.
use async_process::{Child, Command, Stdio};
use futures_lite::{AsyncReadExt, AsyncWriteExt, future};
use std::{io, time::Duration};

#[cfg(target_os = "macos")]
pub(crate) const HELPER: &str = "--ime-english";

#[cfg(target_os = "macos")]
pub(crate) fn run_helper() -> anyhow::Result<()> {
    unsafe extern "C" {
        fn pico_select_english_source() -> i32;
    }
    // SAFETY: main calls this before creating the GPUI application.
    let status = unsafe { pico_select_english_source() };
    anyhow::ensure!(status == 0, "无法选择英文输入源 · OSStatus {status}");
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn launch() -> io::Result<Child> {
    spawn(Command::new(std::env::current_exe()?).arg(HELPER))
}

fn spawn(command: &mut Command) -> io::Result<Child> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
}

pub(super) async fn switch_english(
    launch: impl Future<Output = io::Result<Child>>,
    still_focused: impl FnOnce() -> bool,
) -> anyhow::Result<()> {
    // Dropping the task on a focus change or timeout closes the pipes and
    // terminates the helper. The async-process reaper collects its exit status.
    future::or(
        async {
            let mut child = launch.await?;
            let mut request = [0];
            let output = child.stdout.as_mut().unwrap();
            if output.read(&mut request).await? != 0 {
                anyhow::ensure!(request == *b"?", "输入法助手请求无效");
                if !still_focused() {
                    return Ok(());
                }
                child.stdin.as_mut().unwrap().write_all(b"!").await?;
            }
            let status = child.status().await?;
            anyhow::ensure!(status.success(), "输入法助手退出 · {status}");
            Ok(())
        },
        async {
            gpui::Timer::after(Duration::from_secs(1)).await;
            anyhow::bail!("输入法切换超时")
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    // Use a pipe peer on either desktop OS. Unit tests never touch the user's input source.
    async fn helper(script: &str) -> io::Result<Child> {
        spawn(Command::new("/bin/sh").args(["-c", script]))
    }

    #[test]
    fn confirms_only_while_focused() {
        future::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let selected = dir.path().join("selected");
            for focused in [false, true] {
                let child = spawn(
                    Command::new("/bin/sh")
                        .arg("-c")
                        .arg(r#"printf '?'; [ "$(cat)" = '!' ] && : > "$1""#)
                        .arg("helper")
                        .arg(&selected),
                );
                let mut checked = false;
                switch_english(future::ready(child), || {
                    checked = true;
                    focused
                })
                .await
                .unwrap();
                assert!(checked);
                assert_eq!(selected.exists(), focused);
            }
        });
    }

    #[test]
    fn no_confirmation_when_already_selected_or_failed() {
        future::block_on(async {
            let unexpected = || panic!("no change was requested");
            switch_english(helper("exit 0"), unexpected).await.unwrap();
            assert!(switch_english(helper("exit 1"), unexpected).await.is_err());
            assert!(
                switch_english(helper("printf x"), unexpected)
                    .await
                    .is_err()
            );
        });
    }

    #[test]
    fn stuck_lookup_yields_and_times_out() {
        future::block_on(async {
            let lookup = switch_english(helper("read reply"), || panic!("still looking up"));
            futures_lite::pin!(lookup);
            assert!(future::poll_once(&mut lookup).await.is_none());
            let error = lookup.await.unwrap_err();
            assert!(error.to_string().contains("超时"));
        });
    }
}
