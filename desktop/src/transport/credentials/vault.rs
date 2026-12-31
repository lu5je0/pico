//! Each desktop stores one random key in its system credential store. The local file contains only
//! authenticated ciphertexts indexed by the existing endpoint-bound references.
use super::{Password, check_password};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Login,
    Discovery,
}

pub(super) trait Keychain {
    fn master(&self, access: Access, create: bool) -> Result<Password>;
}

pub(super) struct Vault<K> {
    pub path: PathBuf,
    pub keychain: K,
}

type Entries = BTreeMap<String, String>;

pub(super) fn new_master() -> Result<Password> {
    let mut key = Password(vec![0; AES_256_GCM.key_len()]);
    SystemRandom::new()
        .fill(&mut key.0)
        .map_err(|_| anyhow::anyhow!("无法生成主密钥"))?;
    Ok(key)
}

fn cipher(master: &Password) -> Result<LessSafeKey> {
    Ok(LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, &master.0)
            .map_err(|_| anyhow::anyhow!("pico 主密钥长度无效"))?,
    ))
}

fn seal(master: &Password, record: &str, input: &[u8]) -> Result<String> {
    check_password(input)?;
    let mut nonce = [0; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| anyhow::anyhow!("无法生成随机数"))?;
    // Reserve space for the authentication tag before copying plaintext.
    let mut buf = Password(Vec::with_capacity(input.len() + AES_256_GCM.tag_len()));
    buf.0.extend_from_slice(input);
    cipher(master)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(record.as_bytes()),
            &mut buf.0,
        )
        .map_err(|_| anyhow::anyhow!("无法加密 SSH 密码"))?;
    Ok(STANDARD.encode([nonce.as_slice(), &buf.0].concat()))
}

fn open(master: &Password, record: &str, encoded: &str) -> Result<Password> {
    let mut data = STANDARD.decode(encoded).context("密码文件编码无效")?;
    ensure!(
        data.len() > NONCE_LEN + AES_256_GCM.tag_len(),
        "密码记录不完整"
    );
    let mut buf = Password(data.split_off(NONCE_LEN));
    let nonce =
        Nonce::try_assume_unique_for_key(&data).map_err(|_| anyhow::anyhow!("密码记录无效"))?;
    let plain = cipher(master)?
        .open_in_place(nonce, Aad::from(record.as_bytes()), &mut buf.0)
        .map_err(|_| anyhow::anyhow!("密码记录验证失败，请检查系统凭据库和本机密码文件"))?;
    check_password(plain)?;
    let len = plain.len();
    buf.0.truncate(len);
    Ok(buf)
}

impl<K: Keychain> Vault<K> {
    // A stable lock file serializes independent pico processes across renames.
    fn lock(&self) -> Result<File> {
        fs::create_dir_all(self.path.parent().context("缺少密码目录")?)?;
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.path.with_extension("lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn entries(&self) -> Result<Entries> {
        match fs::read(&self.path) {
            Ok(data) => Ok(serde_json::from_slice(&data).context("本机密码文件损坏")?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Entries::new()),
            Err(e) => Err(e.into()),
        }
    }

    fn commit(&self, entries: &Entries) -> Result<()> {
        let dir = self.path.parent().context("缺少密码目录")?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&serde_json::to_vec(entries)?)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path)?;
        File::open(dir)?.sync_all()?;
        Ok(())
    }

    pub fn store(&self, record: &str, input: &[u8]) -> Result<()> {
        let _guard = self.lock()?;
        let mut entries = self.entries()?;
        ensure!(!entries.contains_key(record), "密码引用重复");
        let master = self.keychain.master(Access::Login, entries.is_empty())?;
        entries.insert(record.to_owned(), seal(&master, record, input)?);
        self.commit(&entries)?;
        let saved = self.entries()?;
        let value = open(
            &master,
            record,
            saved.get(record).context("未能回读已保存的密码")?,
        )?;
        ensure!(value.0 == input, "密码保存校验失败");
        Ok(())
    }

    pub fn read(&self, record: &str, access: Access) -> Result<Password> {
        let entries = self.entries()?;
        let encoded = entries
            .get(record)
            .context("未找到已保存的密码，请重新保存")?;
        open(&self.keychain.master(access, false)?, record, encoded)
    }

    pub fn clear(&self, record: &str) -> Result<()> {
        let _guard = self.lock()?;
        let mut entries = self.entries()?;
        if entries.remove(record).is_some() {
            self.commit(&entries)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

    #[derive(Default)]
    struct TestKeys {
        created: AtomicBool,
        deny: AtomicBool,
        requests: AtomicUsize,
    }
    impl Keychain for TestKeys {
        fn master(&self, access: Access, create: bool) -> Result<Password> {
            self.requests.fetch_add(1, SeqCst);
            ensure!(!self.deny.load(SeqCst), "locked");
            if create {
                assert!(access == Access::Login);
                self.created.store(true, SeqCst);
            }
            ensure!(self.created.load(SeqCst), "absent");
            Ok(Password(vec![123; 32]))
        }
    }

    fn setup() -> (tempfile::TempDir, Vault<TestKeys>) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("credentials-v1.json");
        (
            tmp,
            Vault {
                path,
                keychain: TestKeys::default(),
            },
        )
    }

    #[test]
    fn ignores_old_password_references_and_preserves_jump() -> Result<()> {
        use crate::config::Profile;
        let mut profile: Profile = serde_json::from_value(serde_json::json!({
            "name": "server", "id": "target", "host": "box", "user": "dev",
            "jump": "gateway", "credential": "a".repeat(32)
        }))?;
        assert_eq!(profile.address.host, "box");
        assert_eq!(profile.jump.as_deref(), Some("gateway"));
        assert!(profile.address.credential.is_empty());
        profile.address.credential = "b".repeat(32);
        let saved = serde_json::to_value(&profile)?;
        assert!(saved.get("credential").is_none());
        assert_eq!(saved["vault_credential"], profile.address.credential);
        assert_eq!(
            serde_json::from_value::<Profile>(saved)?.address,
            profile.address
        );
        Ok(())
    }

    #[test]
    fn missing_records_never_request_a_key_or_create_a_vault() -> Result<()> {
        let (tmp, vault) = setup();
        assert!(vault.read("missing", Access::Discovery).is_err());
        assert!(vault.read("missing", Access::Login).is_err());
        assert_eq!(fs::read_dir(tmp.path())?.count(), 0);
        vault.clear("missing")?;
        assert!(!vault.path.exists());
        assert_eq!(vault.keychain.requests.load(SeqCst), 0);
        Ok(())
    }

    #[test]
    fn saved_password_requires_key_access_in_both_modes() -> Result<()> {
        let (_tmp, vault) = setup();
        let sample = b"  saved value ";
        vault.store("one", sample)?;
        assert_eq!(
            fs::metadata(&vault.path)?.permissions().mode() & 0o777,
            0o600
        );
        assert!(!fs::read_to_string(&vault.path)?.contains("saved value"));
        for mode in [Access::Login, Access::Discovery] {
            vault.keychain.deny.store(true, SeqCst);
            assert!(vault.read("one", mode).is_err());
            vault.keychain.deny.store(false, SeqCst);
            assert_eq!(vault.read("one", mode)?.0, sample);
        }
        Ok(())
    }

    #[test]
    fn independent_records_reject_substitution_corruption_and_key_loss() -> Result<()> {
        let (_tmp, vault) = setup();
        let sample = "密码 with spaces ";
        vault.store("one", sample.as_bytes())?;
        vault.store("two", sample.as_bytes())?;
        assert!(vault.store("one", b"replace").is_err());
        let mut entries = vault.entries()?;
        assert_ne!(entries["one"], entries["two"]);
        entries.insert("one".into(), entries["two"].clone());
        vault.commit(&entries)?;
        assert!(vault.read("one", Access::Login).is_err());
        assert_eq!(vault.read("two", Access::Login)?.0, sample.as_bytes());
        vault.clear("one")?;
        assert_eq!(vault.entries()?.len(), 1);
        vault.keychain.created.store(false, SeqCst);
        assert!(vault.read("two", Access::Login).is_err());
        assert!(vault.store("new", b"another").is_err());
        assert!(!vault.keychain.created.load(SeqCst));
        fs::write(&vault.path, b"{")?;
        assert!(vault.read("two", Access::Login).is_err());
        assert!(vault.store("new", b"another").is_err());
        assert_eq!(fs::read(&vault.path)?, b"{");
        Ok(())
    }

    #[test]
    fn concurrent_saves_preserve_all_records() -> Result<()> {
        let (_tmp, vault) = setup();
        let vault = &vault;
        std::thread::scope(|scope| {
            for record in ["one", "two", "three", "four"] {
                scope.spawn(move || vault.store(record, record.as_bytes()).unwrap());
            }
        });
        for record in ["one", "two", "three", "four"] {
            assert_eq!(vault.read(record, Access::Login)?.0, record.as_bytes());
        }
        Ok(())
    }
}
