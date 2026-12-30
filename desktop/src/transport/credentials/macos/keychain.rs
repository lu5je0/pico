//! Generic passwords in the user's default local keychain. Keep all Security
//! and CoreFoundation objects within synchronous calls on the current thread.
use super::super::check_password;
use anyhow::{Result, ensure};
use std::{ffi::c_void, ptr, slice};

type Object = *const c_void;
const UTF8: u32 = 0x0800_0100;
const NOT_FOUND: i32 = -25300;
const SERVICE: &str = "pico SSH password";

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

fn query(record: &str) -> Result<Owned> {
    let service = Owned::string(SERVICE)?;
    let account = Owned::string(record)?;
    // Standard CF callbacks retain each inserted string/data object. The
    // account is a profile-bound opaque reference, never a hostname or user.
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

pub(super) fn store(record: &str, input: &[u8]) -> Result<()> {
    check_password(input)?;
    let dict = query(record)?;
    // Each save gets a fresh random reference. Never overwrite a duplicate.
    let status = unsafe {
        let data = Owned::take(CFDataCreate(
            ptr::null(),
            input.as_ptr(),
            input.len() as isize,
        ))?;
        CFDictionarySetValue(dict.0.cast_mut(), kSecValueData, data.0);
        SecItemAdd(dict.0, ptr::null_mut())
    };
    ensure!(status == 0, "无法保存到系统钥匙串（{status}）");
    Ok(())
}

pub(super) enum Access {
    Login,
    Discovery,
}

pub(super) fn read(record: &str, access: Access) -> Result<Vec<u8>> {
    let dict = query(record)?;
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
        let password = slice::from_raw_parts(bytes, len as usize);
        check_password(password)?;
        Ok(password.to_vec())
    }
}

pub(super) fn clear(record: &str) -> Result<()> {
    let dict = query(record)?;
    let status = unsafe { SecItemDelete(dict.0) };
    ensure!(
        status == 0 || status == NOT_FOUND,
        "无法从系统钥匙串移除密码（{status}）"
    );
    Ok(())
}
