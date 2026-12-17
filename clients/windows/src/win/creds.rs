//! Windows Credential Manager backend (`CredReadW`, `CredWriteW`, `CredDeleteW`,
//! `CredEnumerateW`) keyed under `ai.freefall.app:<ACCOUNT>` (exact macOS Keychain
//! service:account naming).
//!
//! Secrets are stored as `CRED_TYPE_GENERIC` with `CRED_PERSIST_LOCAL_MACHINE`,
//! never written to disk files, and scrubbed from any error strings.

use std::ffi::c_void;
use std::ptr;

use windows::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME};
use windows::Win32::Security::Credentials::{
    CRED_ENUMERATE_FLAGS, CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW,
    CredEnumerateW, CredFree, CredReadW, CredWriteW,
};
use windows::core::{PCWSTR, PWSTR};

use crate::state::creds::{
    CredentialStore, parse_target_account, scrub_secrets_from_error, service_name, target_name, validate_account,
};

/// Maximum credential blob size accepted by Windows Credential Manager (2560 bytes).
const MAX_CRED_BLOB_BYTES: usize = 2560;

/// Windows Credential Manager store for Freefall API keys.
#[derive(Debug, Clone)]
pub struct WinCredentialStore {
    service: String,
}

impl Default for WinCredentialStore {
    fn default() -> Self {
        Self::new()
    }
}

impl WinCredentialStore {
    pub fn new() -> Self {
        Self {
            service: service_name(),
        }
    }

    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decode a Windows `PWSTR` into a Rust `String`.
///
/// # Safety
/// `ptr` must be null or point to a valid NUL-terminated UTF-16 string.
unsafe fn pwstr_to_string(ptr: PWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: caller guarantees valid NUL-terminated UTF-16 buffer.
    unsafe { ptr.to_string().ok() }
}

impl CredentialStore for WinCredentialStore {
    fn save(&self, account: &str, secret: &str) -> Result<(), String> {
        validate_account(account)?;
        let blob = secret.as_bytes();
        if blob.len() > MAX_CRED_BLOB_BYTES {
            return Err("credential value exceeds Windows Credential Manager size limit".into());
        }
        let target = target_name(&self.service, account);
        let mut target_w = to_wide_null(&target);
        let mut user_w = to_wide_null(account);
        let mut blob_buf = blob.to_vec();

        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target_w.as_mut_ptr()),
            Comment: PWSTR::null(),
            LastWritten: FILETIME::default(),
            CredentialBlobSize: blob_buf.len() as u32,
            CredentialBlob: if blob_buf.is_empty() {
                ptr::null_mut()
            } else {
                blob_buf.as_mut_ptr()
            },
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: ptr::null_mut(),
            TargetAlias: PWSTR::null(),
            UserName: PWSTR(user_w.as_mut_ptr()),
        };

        // SAFETY: `cred` pointers (`target_w`, `user_w`, `blob_buf`) remain alive
        // and pinned for the entire synchronous `CredWriteW` call.
        let res = unsafe { CredWriteW(&cred, 0) };
        // Zeroize temporary secret copy in memory before returning.
        blob_buf.fill(0);
        res.map_err(|e| {
            let msg = format!("Windows Credential Manager write failed for {account}: {e}");
            scrub_secrets_from_error(&msg, &[secret])
        })
    }

    fn read(&self, account: &str) -> Result<Option<String>, String> {
        validate_account(account)?;
        let target = target_name(&self.service, account);
        let target_w = to_wide_null(&target);
        let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();

        // SAFETY: `target_w` is NUL-terminated UTF-16; `cred_ptr` receives an OS
        // buffer freed via `CredFree` below.
        let res = unsafe { CredReadW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, Some(0), &mut cred_ptr) };
        match res {
            Ok(()) => {
                if cred_ptr.is_null() {
                    return Ok(None);
                }
                // SAFETY: `CredReadW` succeeded and returned a valid `CREDENTIALW`.
                let secret = unsafe {
                    let c = &*cred_ptr;
                    let val = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                        String::new()
                    } else {
                        let slice = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
                        String::from_utf8_lossy(slice).into_owned()
                    };
                    CredFree(cred_ptr as *const c_void);
                    val
                };
                Ok(if secret.is_empty() { None } else { Some(secret) })
            }
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
            Err(e) => Err(format!("Windows Credential Manager read failed for {account}: {e}")),
        }
    }

    fn has(&self, account: &str) -> bool {
        if validate_account(account).is_err() {
            return false;
        }
        let target = target_name(&self.service, account);
        let target_w = to_wide_null(&target);
        let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();

        // SAFETY: checks existence and immediately frees the OS buffer without
        // copying secret bytes into Rust heap memory.
        let ok = unsafe { CredReadW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, Some(0), &mut cred_ptr) }.is_ok();
        if ok && !cred_ptr.is_null() {
            // SAFETY: valid buffer from `CredReadW`.
            unsafe {
                let c = &*cred_ptr;
                let non_empty = !c.CredentialBlob.is_null() && c.CredentialBlobSize > 0;
                CredFree(cred_ptr as *const c_void);
                non_empty
            }
        } else {
            false
        }
    }

    fn delete(&self, account: &str) -> Result<bool, String> {
        validate_account(account)?;
        let target = target_name(&self.service, account);
        let target_w = to_wide_null(&target);

        // SAFETY: `target_w` is NUL-terminated UTF-16.
        let res = unsafe { CredDeleteW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, Some(0)) };
        match res {
            Ok(()) => Ok(true),
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(false),
            Err(e) => Err(format!("Windows Credential Manager delete failed for {account}: {e}")),
        }
    }

    fn accounts(&self) -> Vec<String> {
        let filter = format!("{}:*", self.service);
        let filter_w = to_wide_null(&filter);
        let mut count: u32 = 0;
        let mut creds_ptr: *mut *mut CREDENTIALW = ptr::null_mut();

        // SAFETY: enumerates generic credentials matching `ai.freefall.app:*` and
        // reads only `TargetName` (never credential blobs), freeing via `CredFree`.
        let res = unsafe {
            CredEnumerateW(
                PCWSTR(filter_w.as_ptr()),
                Some(CRED_ENUMERATE_FLAGS(0)),
                &mut count,
                &mut creds_ptr,
            )
        };
        if res.is_err() || creds_ptr.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        // SAFETY: `creds_ptr` holds `count` valid `*mut CREDENTIALW` entries.
        unsafe {
            let entries = std::slice::from_raw_parts(creds_ptr, count as usize);
            for &entry in entries {
                if !entry.is_null() {
                    let c = &*entry;
                    if c.Type == CRED_TYPE_GENERIC
                        && let Some(target) = pwstr_to_string(c.TargetName)
                        && let Some(account) = parse_target_account(&self.service, &target)
                    {
                        out.push(account.to_string());
                    }
                }
            }
            CredFree(creds_ptr as *const c_void);
        }
        out.sort();
        out.dedup();
        out
    }
}
