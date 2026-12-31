//! Linux keeps a single binary master key in the default Secret Service
//! collection. Only an explicit save to an empty vault can create an item.
use super::{
    ACCOUNT, MASTER, Password, System,
    vault::{Access, new_master},
};
use anyhow::{Context, Result, ensure};
use async_io::Timer;
use futures_lite::future;
use oo7::dbus::Service;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

fn attributes() -> HashMap<&'static str, &'static str> {
    HashMap::from([("application", "pico"), ("account", ACCOUNT)])
}

impl System<'_> {
    pub(super) fn load_master(&self, access: Access, create: bool) -> Result<Password> {
        let timeout = match access {
            Access::Discovery => Duration::from_secs(2),
            Access::Login => Duration::from_secs(15),
        };
        let end = Instant::now() + timeout;
        let cancel = async {
            loop {
                self.check()?;
                ensure!(Instant::now() < end, "访问系统密钥环超时");
                Timer::after(Duration::from_millis(50)).await;
            }
        };
        future::block_on(future::race(master(access, create), cancel))
    }
}

async fn master(access: Access, create: bool) -> Result<Password> {
    let service = Service::encrypted()
        .await
        .context("无法连接系统密钥环，请检查 Secret Service")?;
    let may_create = create && access == Access::Login;
    let collection = if may_create {
        service.default_collection().await?
    } else {
        service
            .with_alias(Service::DEFAULT_COLLECTION)
            .await?
            .context("未找到默认密钥环")?
    };
    if collection.is_locked().await? {
        ensure!(access == Access::Login, "系统密钥环已锁定");
        collection.unlock(None).await?;
    }
    let attrs = attributes();
    let mut items = collection.search_items(&attrs).await?;
    ensure!(items.len() <= 1, "系统密钥环中存在多个 pico 主密钥");
    let item = if let Some(item) = items.pop() {
        if item.is_locked().await? {
            ensure!(access == Access::Login, "pico 主密钥已锁定");
            item.unlock(None).await?;
        }
        item
    } else {
        ensure!(may_create, "未找到 pico 主密钥，请检查系统密钥环");
        let key = new_master()?;
        // The vault write lock serializes first saves. Never replace an item.
        collection
            .create_item(MASTER, &attrs, &key.0, false, None)
            .await?
    };
    let secret = item
        .secret()
        .await
        .context("无法从系统密钥环读取 pico 主密钥")?;
    Ok(Password(secret.as_bytes().to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::credentials::{
        SshHost, clear_password, passwords, reference, save_password, silent,
    };

    #[test]
    #[ignore = "Requires dbus-run-session and gnome-keyring-daemon"]
    fn isolated_linux_vault() -> Result<()> {
        const CHILD: &str = "PICO_TEST_PRIVATE_KEYRING";
        if std::env::var_os(CHILD).is_none() {
            let root = tempfile::tempdir()?;
            let status = std::process::Command::new("dbus-run-session")
                .args(["--", "sh", "-ec", r#"
                    export GNOME_KEYRING_CONTROL="$XDG_RUNTIME_DIR/keyring"
                    printf %s test-only | gnome-keyring-daemon --unlock --components=secrets --control-directory="$GNOME_KEYRING_CONTROL"
                    gnome-keyring-daemon --start --components=secrets --control-directory="$GNOME_KEYRING_CONTROL"
                    exec "$1" --ignored isolated_linux_vault --nocapture
                "#, "test"])
                .arg(std::env::current_exe()?)
                .env(CHILD, "1")
                .env("HOME", root.path())
                .env("XDG_RUNTIME_DIR", root.path())
                .env("XDG_DATA_HOME", root.path().join("data"))
                .env("XDG_CONFIG_HOME", root.path().join("config"))
                .env("XDG_CACHE_HOME", root.path().join("cache"))
                .env("PICO_CONFIG_DIR", root.path().join("pico"))
                .env_remove("GNOME_KEYRING_PID")
                .env_remove("GNOME_KEYRING_CONTROL")
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .status()?;
            ensure!(status.success(), "临时密钥环测试失败");
            return Ok(());
        }
        let service = future::block_on(Service::encrypted())?;
        let collection =
            future::block_on(service.with_alias(Service::DEFAULT_COLLECTION))?.unwrap();
        assert!(future::block_on(collection.items())?.is_empty());
        let mut gateway = SshHost {
            host: "gateway".into(),
            ..Default::default()
        };
        let mut target = SshHost {
            host: "target".into(),
            ..Default::default()
        };
        gateway.credential = save_password(&gateway, "  gateway sample ")?;
        target.credential = save_password(&target, "目标测试密码")?;
        let items = future::block_on(collection.items())?;
        assert_eq!(items.len(), 1);
        assert_eq!(future::block_on(items[0].label())?, MASTER);
        assert_eq!(future::block_on(items[0].secret())?.as_bytes().len(), 32);
        let end = Instant::now() + Duration::from_secs(3);
        assert_eq!(silent(&gateway, end).unwrap().0, b"  gateway sample ");
        let vault = passwords(None, None);
        let key = reference(&target, &target.credential)?;
        clear_password(&gateway)?;
        assert_eq!(
            vault.read(&key, Access::Login)?.0,
            "目标测试密码".as_bytes()
        );
        future::block_on(collection.lock(None))?;
        assert!(vault.read(&key, Access::Discovery).is_err());
        assert!(future::block_on(collection.is_locked())?);
        clear_password(&target)?;
        assert!(future::block_on(collection.is_locked())?);
        Ok(())
    }
}
