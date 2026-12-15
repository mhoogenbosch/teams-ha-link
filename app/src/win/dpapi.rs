//! DPAPI (CurrentUser scope) with app-specific entropy for the MQTT password.

use teams_ha_link::core::engine::PlatformError;
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;
use zeroize::Zeroizing;

/// Additional entropy for DPAPI. This is NOT a secret: it is a fixed value in a public
/// binary, so any program running as the same Windows user can still decrypt the blob by
/// passing the same value. It only stops the blob from being decrypted by accident with
/// the plain CurrentUser key. DPAPI protects against other users and offline copies of the
/// file, not against software running as you.
const ENTROPY: &[u8] = b"TeamsHaLink.v1.mqtt-password";

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    }
}

/// Copies the output blob and frees it.
///
/// # Safety
/// `out` must have been filled by `CryptProtectData`/`CryptUnprotectData`.
unsafe fn take(out: &CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
    // SAFETY: per the caller contract, pbData points to cbData bytes allocated with LocalAlloc.
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    // SAFETY: wipe the system buffer before freeing it; it is valid for cbData bytes.
    unsafe {
        std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
        let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
    }
    Zeroizing::new(v)
}

pub fn protect(plain: &[u8]) -> Result<Vec<u8>, PlatformError> {
    let input = blob(plain);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: all blobs point to live buffers for the duration of the call; `out` is filled
    // by the system and released in `take`.
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .map_err(|e| super::util::map_err(&e))?;
        Ok(take(&out).to_vec())
    }
}

pub fn unprotect(protected: &[u8]) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
    let input = blob(protected);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect`.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .map_err(|e| super::util::map_err(&e))?;
        Ok(take(&out))
    }
}
