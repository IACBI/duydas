//! A generic credential, which stays on this machine. Checked against wincred.h of the Windows SDK.

use std::ffi::c_void;
use std::io;
use std::ptr::{self, NonNull};

use super::Error;
use crate::crypto::wipe;

const CRED_TYPE_GENERIC: u32 = 1;
/// Kept after the user signs out of Windows, and not taken along to other machines.
const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
const ERROR_NOT_FOUND: i32 = 1168;
/// This way of being signed in to Windows has no credentials, such as over the network.
const ERROR_NO_SUCH_LOGON_SESSION: i32 = 1312;

/// `CREDENTIALW`.
#[repr(C)]
struct Credential {
    flags: u32,
    kind: u32,
    target_name: *const u16,
    comment: *const u16,
    /// `FILETIME`, two numbers of 32 bits.
    last_written: [u32; 2],
    blob_size: u32,
    blob: *mut u8,
    persist: u32,
    attribute_count: u32,
    attributes: *mut c_void,
    target_alias: *const u16,
    user_name: *const u16,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn CredWriteW(credential: *const Credential, flags: u32) -> i32;
    fn CredReadW(
        target_name: *const u16,
        kind: u32,
        flags: u32,
        credential: *mut *mut Credential,
    ) -> i32;
    fn CredDeleteW(target_name: *const u16, kind: u32, flags: u32) -> i32;
    fn CredFree(buffer: *mut c_void);
}

fn wide(text: &str) -> Vec<u16> {
    // A NUL would end the name early.
    text.encode_utf16()
        .filter(|unit| *unit != 0)
        .chain([0])
        .collect()
}

/// What the call before this one failed with. `None` if there is no such credential.
fn failure() -> Option<Error> {
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(ERROR_NOT_FOUND) => None,
        Some(ERROR_NO_SUCH_LOGON_SESSION) => Some(Error::Missing),
        _ => Some(Error::System(error.to_string())),
    }
}

#[derive(Debug)]
pub(super) struct Place {
    target: Vec<u16>,
    user: Vec<u16>,
}

impl Place {
    pub(super) fn new(service: &str, account: &str) -> Self {
        Self {
            target: wide(&format!("{service}/{account}")),
            user: wide(account),
        }
    }

    /// It never asks.
    #[expect(clippy::unused_self, reason = "other systems do")]
    pub(super) fn may_ask_again(&mut self) {}

    pub(super) fn load(&mut self) -> Result<Option<Vec<u8>>, Error> {
        let mut found = ptr::null_mut();
        // SAFETY: the name ends with a NUL, and the result is written through a pointer to a local.
        let read = unsafe { CredReadW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0, &raw mut found) };
        if read == 0 {
            return failure().map_or(Ok(None), Err);
        }
        let Some(found) = NonNull::new(found) else {
            return Err(Error::System("no credential, and no error".to_owned()));
        };
        // SAFETY: the call succeeded, so this is a credential, alive until it is freed below.
        let credential = unsafe { found.as_ref() };
        let secret = if credential.blob.is_null() {
            Vec::new()
        } else {
            // SAFETY: the blob is part of the buffer that the call gave to this function alone, with
            // so many bytes, and nothing else points into it.
            let blob = unsafe {
                std::slice::from_raw_parts_mut(credential.blob, credential.blob_size as usize)
            };
            let secret = blob.to_vec();
            wipe(blob);
            secret
        };
        // SAFETY: the buffer is from `CredReadW`, freed once, and not used after this.
        unsafe { CredFree(found.as_ptr().cast()) };
        Ok(Some(secret))
    }

    pub(super) fn save(&mut self, secret: &[u8]) -> Result<(), Error> {
        let credential = Credential {
            flags: 0,
            kind: CRED_TYPE_GENERIC,
            target_name: self.target.as_ptr(),
            comment: ptr::null(),
            last_written: [0; 2],
            blob_size: u32::try_from(secret.len()).map_err(|_| Error::TooLong)?,
            // The function only reads it.
            blob: secret.as_ptr().cast_mut(),
            persist: CRED_PERSIST_LOCAL_MACHINE,
            attribute_count: 0,
            attributes: ptr::null_mut(),
            target_alias: ptr::null(),
            user_name: self.user.as_ptr(),
        };
        // SAFETY: every pointer in it is null, or to something that outlives the call: two names
        // that end with a NUL, and the blob with its length.
        if unsafe { CredWriteW(&raw const credential, 0) } == 0 {
            return Err(failure().unwrap_or(Error::Missing));
        }
        Ok(())
    }

    pub(super) fn clear(&mut self) -> Result<(), Error> {
        // SAFETY: the name ends with a NUL.
        if unsafe { CredDeleteW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            return failure().map_or(Ok(()), Err);
        }
        Ok(())
    }
}
