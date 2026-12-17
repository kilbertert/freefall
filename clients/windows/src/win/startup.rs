//! Launch-at-sign-in via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//! (`Freefall` registry value).
//!
//! Off by default: nothing is written to the Registry until the user turns on
//! Launch at sign-in in Settings > General or Onboarding. The Registry key is
//! the single source of truth.

use std::path::Path;

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::PCWSTR;

pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE_NAME: &str = "Freefall";

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Format a quoted Windows Run command (`"C:\Program Files\Freefall\bin\Freefall.exe"`).
pub fn format_run_command(exe_path: &Path) -> Result<String, String> {
    let s = exe_path
        .to_str()
        .ok_or_else(|| "executable path is not valid UTF-8".to_string())?
        .trim();
    if s.is_empty() || s.contains('"') || s.contains('\0') || s.contains('\r') || s.contains('\n') {
        return Err("executable path contains unsafe characters".into());
    }
    Ok(format!("\"{s}\""))
}

/// Read the raw `Freefall` value under `HKCU\...\Run`, if present.
pub fn read_run_entry() -> Result<Option<String>, String> {
    let subkey = to_wide_null(RUN_SUBKEY);
    let value_name = to_wide_null(RUN_VALUE_NAME);
    let mut hkey = HKEY::default();

    // SAFETY: opens HKCU Run key for read-only query; closed before returning.
    let open = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if open == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if open.is_err() {
        return Err(format!("cannot open startup registry key: {open:?}"));
    }

    let result = (|| -> Result<Option<String>, String> {
        let mut kind = REG_VALUE_TYPE(0);
        let mut byte_len: u32 = 0;
        // SAFETY: first call queries required byte size.
        let size_status = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut byte_len),
            )
        };
        if size_status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if size_status.is_err() {
            return Err(format!("cannot query startup value: {size_status:?}"));
        }
        if kind != REG_SZ || byte_len == 0 {
            return Ok(None);
        }
        let mut buf = vec![0u8; byte_len as usize];
        // SAFETY: second call reads `byte_len` bytes into `buf`.
        let read_status = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut kind),
                Some(buf.as_mut_ptr()),
                Some(&mut byte_len),
            )
        };
        if read_status.is_err() {
            return Err(format!("cannot read startup value: {read_status:?}"));
        }
        let u16_count = (byte_len as usize) / 2;
        let mut units = Vec::with_capacity(u16_count);
        for chunk in buf[..u16_count * 2].chunks_exact(2) {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        while units.last() == Some(&0) {
            units.pop();
        }
        Ok(Some(String::from_utf16_lossy(&units)))
    })();

    // SAFETY: closes handle opened above.
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

/// True when `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Freefall` is set.
pub fn is_launch_at_signin_enabled() -> bool {
    read_run_entry().ok().flatten().is_some_and(|v| !v.trim().is_empty())
}

/// Register `exe_path` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Freefall`.
pub fn enable_launch_at_signin(exe_path: &Path) -> Result<(), String> {
    let command = format_run_command(exe_path)?;
    let subkey = to_wide_null(RUN_SUBKEY);
    let value_name = to_wide_null(RUN_VALUE_NAME);
    let value_w = to_wide_null(&command);
    let value_bytes: Vec<u8> = value_w.iter().flat_map(|u| u.to_le_bytes()).collect();

    let mut hkey = HKEY::default();
    // SAFETY: creates or opens HKCU Run key with write access; closed below.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(format!("cannot open startup registry key for write: {status:?}"));
    }

    // SAFETY: `value_bytes` contains NUL-terminated UTF-16LE `REG_SZ` data.
    let set_status = unsafe { RegSetValueExW(hkey, PCWSTR(value_name.as_ptr()), Some(0), REG_SZ, Some(&value_bytes)) };
    // SAFETY: closes handle opened above.
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if set_status.is_err() {
        return Err(format!("cannot write startup registry value: {set_status:?}"));
    }
    Ok(())
}

/// Remove the `Freefall` value from `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn disable_launch_at_signin() -> Result<(), String> {
    let subkey = to_wide_null(RUN_SUBKEY);
    let value_name = to_wide_null(RUN_VALUE_NAME);
    let mut hkey = HKEY::default();

    // SAFETY: opens HKCU Run key to delete `Freefall` value; closed below.
    let open = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if open == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if open.is_err() {
        return Err(format!("cannot open startup registry key for delete: {open:?}"));
    }

    // SAFETY: deletes value name if present.
    let del = unsafe { RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr())) };
    // SAFETY: closes handle opened above.
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if del == ERROR_FILE_NOT_FOUND || del.is_ok() {
        Ok(())
    } else {
        Err(format!("cannot remove startup registry value: {del:?}"))
    }
}

/// Concrete Windows implementation of [`crate::state::app_state::LoginItemService`].
#[derive(Debug, Clone)]
pub struct WinStartupService {
    pub exe_path: std::path::PathBuf,
}

impl WinStartupService {
    pub fn current_exe() -> Self {
        Self {
            exe_path: std::env::current_exe().unwrap_or_default(),
        }
    }
}

impl crate::state::app_state::LoginItemService for WinStartupService {
    fn is_enabled(&self) -> bool {
        is_launch_at_signin_enabled()
    }

    fn enable(&self) -> Result<(), String> {
        enable_launch_at_signin(&self.exe_path)
    }

    fn disable(&self) -> Result<(), String> {
        disable_launch_at_signin()
    }
}
