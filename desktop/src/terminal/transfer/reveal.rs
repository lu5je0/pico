//! Ask the file manager to select the saved file, never launch the file itself.
use std::path::Path;

#[cfg(target_os = "linux")]
pub(super) async fn show(path: &Path) -> anyhow::Result<()> {
    use futures_lite::{StreamExt, future};
    use std::{collections::HashMap, time::Duration};

    const MANAGER: &str = "org.freedesktop.FileManager1";
    const WINDOWS: &str = "OpenWindowsWithLocations";
    type Locations = HashMap<String, Vec<String>>;

    let uri = url::Url::from_file_path(path).map_err(|_| anyhow::anyhow!("无效的保存路径"))?;
    let bus = zbus::Connection::session().await?;
    let proxy = zbus::Proxy::new(&bus, MANAGER, "/org/freedesktop/FileManager1", MANAGER).await?;
    let uris = [uri.as_str()];
    let args = (uris.as_slice(), "");

    // Nautilus 51 can clear the initial selection while loading a new window.
    // Reapply it only when that window reports the requested directory as open.
    let contains_folder = |locations: &[String]| {
        locations.iter().any(|s| {
            url::Url::parse(s)
                .ok()
                .and_then(|url| url.to_file_path().ok())
                .as_deref()
                == path.parent()
        })
    };
    let new_view = proxy
        .get_property::<Locations>(WINDOWS)
        .await
        .is_ok_and(|windows| !windows.values().any(|uris| contains_folder(uris)));
    let mut changes = proxy.receive_property_changed::<Locations>(WINDOWS).await;
    proxy.call::<_, _, ()>("ShowItems", &args).await?;
    if new_view {
        let ready = async {
            while let Some(change) = changes.next().await {
                let Ok(windows) = change.get().await else {
                    break;
                };
                if windows.iter().any(|(id, uris)| {
                    id.starts_with("/org/gnome/Nautilus/window/") && contains_folder(uris)
                }) {
                    return true;
                }
            }
            false
        };
        let timeout = async {
            async_io::Timer::after(Duration::from_secs(2)).await;
            false
        };
        if future::race(ready, timeout).await {
            proxy.call::<_, _, ()>("ShowItems", &args).await?;
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) async fn show(path: &Path) -> anyhow::Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .status()?;
    anyhow::ensure!(status.success(), "Finder 无法选中文件");
    Ok(())
}
