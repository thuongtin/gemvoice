//! The key in the Windows Credential Manager: one generic credential named
//! `com.thuongtin.gemvoice/GEMINI_API_KEY`, kept for this user on this
//! computer (`CRED_PERSIST_LOCAL_MACHINE`, not roamed). Errors carry only
//! the Win32 error code, never the secret.

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};

use super::{ACCOUNT, KeyError, SERVICE};

/// The credential's name, NUL-terminated UTF-16.
fn target() -> Vec<u16> {
    format!("{SERVICE}/{ACCOUNT}").encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error() -> KeyError {
    // SAFETY: no arguments.
    KeyError::Keychain(format!("error {}", unsafe { GetLastError() }))
}

pub fn read() -> Result<Option<String>, KeyError> {
    let target = target();
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `target` is NUL-terminated; `found` receives a buffer freed below.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 {
        // SAFETY: no arguments.
        return if unsafe { GetLastError() } == ERROR_NOT_FOUND { Ok(None) } else { Err(last_error()) };
    }
    // SAFETY: CredReadW succeeded, so `found` points to a credential whose
    // blob holds `CredentialBlobSize` bytes; it is freed once copied.
    let bytes = unsafe {
        let credential = &*found;
        let blob = if credential.CredentialBlob.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize).to_vec()
        };
        CredFree(found.cast());
        blob
    };
    String::from_utf8(bytes).map(Some).map_err(|_| KeyError::Keychain("not UTF-8".into()))
}

pub fn write(secret: &str) -> Result<(), KeyError> {
    let mut target = target();
    let mut user = wide(ACCOUNT);
    let mut blob = secret.as_bytes().to_vec();
    let credential = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        Comment: std::ptr::null_mut(),
        LastWritten: FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
        CredentialBlobSize: u32::try_from(blob.len()).map_err(|_| KeyError::Keychain("too long".into()))?,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: user.as_mut_ptr(),
    };
    // SAFETY: every pointer in `credential` refers to a buffer alive for the call.
    let ok = unsafe { CredWriteW(&credential, 0) } != 0;
    blob.fill(0);
    if ok { Ok(()) } else { Err(last_error()) }
}

pub fn delete() -> Result<(), KeyError> {
    let target = target();
    // SAFETY: `target` is NUL-terminated.
    if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } != 0 {
        return Ok(());
    }
    // SAFETY: no arguments.
    if unsafe { GetLastError() } == ERROR_NOT_FOUND { Ok(()) } else { Err(last_error()) }
}
