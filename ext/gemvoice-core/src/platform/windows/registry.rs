//! Reading and writing string values of the registry, for the microphone
//! privacy switches (read only), the opt-in `Run` entry of launch at login,
//! and the uninstall entry of an installed copy (kept in step with the app,
//! removed by the cleanup of `--uninstall`).

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};

/// The hive a value lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

impl Hive {
    fn key(self) -> HKEY {
        match self {
            Hive::CurrentUser => HKEY_CURRENT_USER,
            Hive::LocalMachine => HKEY_LOCAL_MACHINE,
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A string value; `None` when the key or the value is missing or unreadable.
pub fn read(hive: Hive, path: &str, name: &str) -> Option<String> {
    let (path, name) = (wide(path), wide(name));
    let mut buffer = [0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: NUL-terminated names; the buffer size is given in bytes.
    let status = unsafe {
        RegGetValueW(
            hive.key(),
            path.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let units = (size as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..units]);
    Some(text.trim_end_matches('\0').to_owned())
}

/// A binary value (up to 64 bytes); `None` when missing or unreadable.
pub fn read_binary(hive: Hive, path: &str, name: &str) -> Option<Vec<u8>> {
    let (path, name) = (wide(path), wide(name));
    let mut buffer = [0u8; 64];
    let mut size = buffer.len() as u32;
    // SAFETY: NUL-terminated names; the buffer size is given in bytes.
    let status = unsafe {
        RegGetValueW(
            hive.key(),
            path.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    (status == ERROR_SUCCESS).then(|| buffer[..(size as usize).min(buffer.len())].to_vec())
}

/// Writes a string value in the current user's hive (the key is created when missing).
pub fn write_user(path: &str, name: &str, value: &str) -> Result<(), String> {
    let (path, name, data) = (wide(path), wide(name), wide(value));
    // SAFETY: NUL-terminated strings; the data size is given in bytes with its NUL.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    };
    if status == ERROR_SUCCESS { Ok(()) } else { Err(format!("registry error {status}")) }
}

/// Deletes a value in the current user's hive; a missing one is fine.
pub fn delete_user(path: &str, name: &str) -> Result<(), String> {
    let (path, name) = (wide(path), wide(name));
    // SAFETY: NUL-terminated strings.
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr()) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("registry error {status}"))
    }
}

/// Deletes a key of the current user's hive with everything in it; a
/// missing one is fine.
pub fn delete_user_key(path: &str) -> Result<(), String> {
    let path = wide(path);
    // SAFETY: a NUL-terminated subkey path under the open hive key.
    let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr()) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("registry error {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_goes_with_its_values() {
        let path = format!(r"Software\GemVoiceTestDeleteKey{}", std::process::id());
        write_user(&path, "A", "1").unwrap();
        assert_eq!(read(Hive::CurrentUser, &path, "A").as_deref(), Some("1"));
        delete_user_key(&path).unwrap();
        assert_eq!(read(Hive::CurrentUser, &path, "A"), None);
        delete_user_key(&path).expect("a missing key is fine");
    }

    #[test]
    fn a_missing_value_reads_as_none() {
        assert_eq!(read(Hive::CurrentUser, r"Software\GemVoiceTestDoesNotExist", "Nope"), None);
        assert_eq!(read_binary(Hive::CurrentUser, r"Software\GemVoiceTestDoesNotExist", "Nope"), None);
    }

    #[test]
    fn a_present_system_value_reads() {
        let root = read(Hive::LocalMachine, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "SystemRoot");
        assert!(root.is_some_and(|r| r.to_ascii_lowercase().contains("windows")));
    }
}
