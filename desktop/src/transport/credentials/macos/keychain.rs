//! Generic passwords in the user's default local keychain. Keep all Security
//! and CoreFoundation objects within synchronous calls on the current thread.
use super::super::{
    Password, check_password,
    vault::{Access, Keychain},
};
use anyhow::{Context, Result, ensure};
use ring::rand::{SecureRandom, SystemRandom};
use std::{ffi::c_void, ptr, slice};

type Object = *const c_void;
const UTF8: u32 = 0x0800_0100;
const NOT_FOUND: i32 = -25300;
const LEGACY: &str = "pico SSH password";
const MASTER: &str = "pico SSH vault";
const ACCOUNT: &str = "master-v1";
const DUPLICATE: i32 = -25299;

// The callback tables are exported structs. Only their addresses cross the
// bridge, so their fields and layout need not be replicated here.
#[repr(C)]
struct Callbacks {
    _opaque: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: Callbacks;
    static kCFTypeDictionaryValueCallBacks: Callbacks;
    static kCFBooleanTrue: Object;
    fn CFRelease(value: Object);
    fn CFGetTypeID(value: Object) -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFDataGetBytePtr(data: Object) -> *const u8;
    fn CFDataGetLength(data: Object) -> isize;
    fn CFDataCreate(alloc: Object, bytes: *const u8, len: isize) -> Object;
    fn CFStringCreateWithBytes(
        alloc: Object,
        bytes: *const u8,
        len: isize,
        encoding: u32,
        external: u8,
    ) -> Object;
    fn CFDictionaryCreateMutable(
        alloc: Object,
        capacity: isize,
        key_callbacks: *const Callbacks,
        value_callbacks: *const Callbacks,
    ) -> *mut c_void;
    fn CFDictionarySetValue(dict: *mut c_void, key: Object, value: Object);
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: Object;
    static kSecClassGenericPassword: Object;
    static kSecAttrService: Object;
    static kSecAttrAccount: Object;
    static kSecValueData: Object;
    static kSecReturnData: Object;
    static kSecUseAuthenticationUI: Object;
    static kSecUseAuthenticationUISkip: Object;
    fn SecItemAdd(query: Object, result: *mut Object) -> i32;
    fn SecItemCopyMatching(query: Object, result: *mut Object) -> i32;
    fn SecItemDelete(query: Object) -> i32;
}

/// One +1 reference from a Create or Copy call, including on early returns.
struct Owned(Object);

impl Owned {
    unsafe fn take(value: Object) -> Result<Self> {
        ensure!(!value.is_null(), "无法读取系统钥匙串");
        Ok(Self(value))
    }

    fn string(s: &str) -> Result<Self> {
        unsafe {
            Self::take(CFStringCreateWithBytes(
                ptr::null(),
                s.as_ptr(),
                s.len() as isize,
                UTF8,
                0,
            ))
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

fn query(service: &str, record: &str) -> Result<Owned> {
    let service = Owned::string(service)?;
    let account = Owned::string(record)?;
    // Standard CF callbacks retain each inserted string/data object. The
    // account is an opaque identifier, never a hostname or user.
    unsafe {
        let dict = Owned::take(CFDictionaryCreateMutable(
            ptr::null(),
            0,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        ))?;
        CFDictionarySetValue(dict.0.cast_mut(), kSecClass, kSecClassGenericPassword);
        CFDictionarySetValue(dict.0.cast_mut(), kSecAttrService, service.0);
        CFDictionarySetValue(dict.0.cast_mut(), kSecAttrAccount, account.0);
        Ok(dict)
    }
}

fn add(service: &str, record: &str, input: &[u8]) -> Result<()> {
    let dict = query(service, record)?;
    let status = unsafe {
        let data = Owned::take(CFDataCreate(
            ptr::null(),
            input.as_ptr(),
            input.len() as isize,
        ))?;
        CFDictionarySetValue(dict.0.cast_mut(), kSecValueData, data.0);
        SecItemAdd(dict.0, ptr::null_mut())
    };
    // Another process may have created the same key. Always read the winner.
    ensure!(
        status == 0 || status == DUPLICATE,
        "无法保存到系统钥匙串（{status}）"
    );
    Ok(())
}

fn read(service: &str, record: &str, access: Access) -> Result<Option<Password>> {
    let dict = query(service, record)?;
    let mut result = ptr::null();
    // Apply the UI policy only to this query. A global interaction switch
    // would race an explicit save or login elsewhere in the same process.
    unsafe {
        CFDictionarySetValue(dict.0.cast_mut(), kSecReturnData, kCFBooleanTrue);
        if matches!(access, Access::Discovery) {
            CFDictionarySetValue(
                dict.0.cast_mut(),
                kSecUseAuthenticationUI,
                kSecUseAuthenticationUISkip,
            );
        }
        let status = SecItemCopyMatching(dict.0, &mut result);
        if status == NOT_FOUND {
            return Ok(None);
        }
        ensure!(status == 0, "系统钥匙串中的密码不可用（{status}）");
        let data = Owned::take(result)?;
        ensure!(
            CFGetTypeID(data.0) == CFDataGetTypeID(),
            "钥匙串记录类型错误"
        );
        let len = CFDataGetLength(data.0);
        let bytes = CFDataGetBytePtr(data.0);
        ensure!(
            (1..=4096).contains(&len) && !bytes.is_null(),
            "钥匙串记录无效"
        );
        // The immutable CFData is held through the copy. The caller moves
        // this allocation directly into Password for erasure on drop.
        Ok(Some(Password(
            slice::from_raw_parts(bytes, len as usize).to_vec(),
        )))
    }
}

fn clear(service: &str, record: &str) -> Result<()> {
    let dict = query(service, record)?;
    let status = unsafe { SecItemDelete(dict.0) };
    ensure!(
        status == 0 || status == NOT_FOUND,
        "无法从系统钥匙串移除密码（{status}）"
    );
    Ok(())
}

pub(super) struct System;

impl Keychain for System {
    fn master(&self, access: Access, create: bool) -> Result<Password> {
        if let Some(key) = read(MASTER, ACCOUNT, access)? {
            return Ok(key);
        }
        ensure!(
            create && access == Access::Login,
            "未找到 pico 主密钥，请检查登录钥匙串"
        );
        let mut key = Password(vec![0; 32]);
        SystemRandom::new()
            .fill(&mut key.0)
            .map_err(|_| anyhow::anyhow!("无法生成主密钥"))?;
        add(MASTER, ACCOUNT, &key.0)?;
        read(MASTER, ACCOUNT, access)?.context("未能回读 pico 主密钥")
    }

    fn legacy(&self, record: &str) -> Result<Password> {
        let value = read(LEGACY, record, Access::Login)?.context("未找到保存的 SSH 密码")?;
        check_password(&value.0)?;
        Ok(value)
    }

    fn remove_legacy(&self, record: &str) -> Result<()> {
        clear(LEGACY, record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "creates and removes a unique test entry in the local macOS Keychain"]
    fn macos_keychain_round_trip() {
        let id = crate::transport::session_id();
        let sample = [0xff, 0, 10, 13].repeat(8);
        add("pico SSH vault test", &id, &sample).unwrap();
        let explicit = read("pico SSH vault test", &id, Access::Login);
        let silent = read("pico SSH vault test", &id, Access::Discovery);
        clear("pico SSH vault test", &id).unwrap();
        assert!(explicit.unwrap().unwrap().0 == sample);
        assert!(silent.unwrap().unwrap().0 == sample);
        assert!(
            read("pico SSH vault test", &id, Access::Discovery)
                .unwrap()
                .is_none()
        );
    }
}
