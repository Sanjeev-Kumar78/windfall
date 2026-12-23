//! API keys in Windows Credential Manager (`windfall:<ENV_NAME>`), never in files.

use crate::wide;
use anyhow::{bail, Result};
use windows::core::PWSTR;
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};

const MAX_BLOB_BYTES: usize = 2560; // CRED_MAX_CREDENTIAL_BLOB_SIZE

fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.contains('\0') {
        bail!("invalid credential name");
    }
    Ok(())
}

fn target(name: &str) -> Vec<u16> {
    wide(&format!("windfall:{name}"))
}

pub fn read(name: &str) -> Option<String> {
    if validate_name(name).is_err() {
        return None;
    }
    unsafe {
        let t = target(name);
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        CredReadW(windows::core::PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None, &mut p).ok()?;
        let c = &*p;
        if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
            CredFree(p as *const _);
            return None;
        }
        let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        let s = String::from_utf16_lossy(&units);
        CredFree(p as *const _);
        Some(s)
    }
}

pub fn write(name: &str, secret: &str) -> Result<()> {
    validate_name(name)?;
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return delete(name);
    }
    let blob: Vec<u8> = trimmed.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    if blob.len() > MAX_BLOB_BYTES {
        bail!("secret is too long for Windows Credential Manager ({} bytes > {MAX_BLOB_BYTES})", blob.len());
    }
    unsafe {
        let mut t = target(name);
        let mut user = wide("windfall");
        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(t.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        if let Err(e) = CredWriteW(&cred, 0) {
            bail!("could not save the key in Credential Manager: {e}");
        }
    }
    Ok(())
}

pub fn delete(name: &str) -> Result<()> {
    validate_name(name)?;
    unsafe {
        let t = target(name);
        if let Err(e) = CredDeleteW(windows::core::PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None) {
            if e.code() != ERROR_NOT_FOUND.to_hresult() {
                bail!("could not delete the key from Credential Manager: {e}");
            }
        }
    }
    Ok(())
}

/// Environment first, then Credential Manager.
pub fn lookup(env_name: &str) -> Option<String> {
    std::env::var(env_name).ok().filter(|v| !v.trim().is_empty()).or_else(|| read(env_name))
}
