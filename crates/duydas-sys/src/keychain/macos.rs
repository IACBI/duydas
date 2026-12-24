//! A generic password in the user's keychain. The names and numbers are those of Apple's SecItem.h
//! and SecBase.h.
//!
//! It is the older kind of keychain, in a file. The newer one takes only programs with an
//! entitlement, which a build without a developer's signature does not have.

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use super::Error;

type CfRef = *const c_void;

/// `CFDictionaryKeyCallBacks` and `CFDictionaryValueCallBacks`, of which only the address is needed.
#[repr(C)]
struct CallBacks {
    _private: [u8; 0],
}

const UTF8: u32 = 0x0800_0100;

const ERR_SEC_USER_CANCELED: i32 = -128;
const ERR_SEC_NOT_AVAILABLE: i32 = -25291;
const ERR_SEC_AUTH_FAILED: i32 = -25293;
const ERR_SEC_NO_SUCH_KEYCHAIN: i32 = -25294;
const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
const ERR_SEC_NO_DEFAULT_KEYCHAIN: i32 = -25307;
const ERR_SEC_INTERACTION_NOT_ALLOWED: i32 = -25308;
const ERR_SEC_INTERACTION_REQUIRED: i32 = -25315;

/// More than anyone has.
const MOST_KEYCHAINS: usize = 100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: CallBacks;
    static kCFTypeDictionaryValueCallBacks: CallBacks;
    static kCFBooleanTrue: CfRef;
    fn CFRelease(object: CfRef);
    fn CFDataCreate(allocator: CfRef, bytes: *const u8, length: isize) -> CfRef;
    fn CFDataGetLength(data: CfRef) -> isize;
    fn CFDataGetBytePtr(data: CfRef) -> *const u8;
    fn CFStringCreateWithBytes(
        allocator: CfRef,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        external: u8,
    ) -> CfRef;
    fn CFDictionaryCreateMutable(
        allocator: CfRef,
        capacity: isize,
        keys: *const CallBacks,
        values: *const CallBacks,
    ) -> CfRef;
    fn CFDictionarySetValue(dictionary: CfRef, key: CfRef, value: CfRef);
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: CfRef;
    static kSecClassGenericPassword: CfRef;
    static kSecAttrService: CfRef;
    static kSecAttrAccount: CfRef;
    static kSecAttrLabel: CfRef;
    static kSecReturnData: CfRef;
    static kSecValueData: CfRef;
    fn SecItemAdd(attributes: CfRef, result: *mut CfRef) -> i32;
    fn SecItemUpdate(query: CfRef, attributes: CfRef) -> i32;
    fn SecItemCopyMatching(query: CfRef, result: *mut CfRef) -> i32;
    fn SecItemDelete(query: CfRef) -> i32;
}

/// An object of Core Foundation's that is this value's own.
struct Owned(NonNull<c_void>);

impl Owned {
    /// Takes what a function that creates or copies gave.
    fn new(object: CfRef) -> Result<Self, Error> {
        NonNull::new(object.cast_mut())
            .map(Self)
            .ok_or_else(|| Error::System("Core Foundation gave nothing".to_owned()))
    }

    fn get(&self) -> CfRef {
        self.0.as_ptr()
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the object is this value's own, released once.
        unsafe { CFRelease(self.get()) };
    }
}

fn length(bytes: &[u8]) -> Result<isize, Error> {
    isize::try_from(bytes.len()).map_err(|_| Error::TooLong)
}

fn string(text: &str) -> Result<Owned, Error> {
    let length = length(text.as_bytes())?;
    // SAFETY: the bytes are readable for their length and are copied.
    let string = unsafe { CFStringCreateWithBytes(ptr::null(), text.as_ptr(), length, UTF8, 0) };
    Owned::new(string)
}

fn data(bytes: &[u8]) -> Result<Owned, Error> {
    let length = length(bytes)?;
    // SAFETY: the bytes are readable for their length and are copied.
    Owned::new(unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), length) })
}

fn dictionary() -> Result<Owned, Error> {
    let keys = &raw const kCFTypeDictionaryKeyCallBacks;
    let values = &raw const kCFTypeDictionaryValueCallBacks;
    // SAFETY: the callbacks are Core Foundation's own, for its own objects.
    Owned::new(unsafe { CFDictionaryCreateMutable(ptr::null(), 0, keys, values) })
}

/// Both must be alive objects of Core Foundation's; the dictionary retains them.
fn set(dictionary: &Owned, key: CfRef, value: CfRef) {
    // SAFETY: the dictionary is one that can change, from `dictionary`, and all callers in this
    // file give the framework's constants and objects that are alive.
    unsafe { CFDictionarySetValue(dictionary.get(), key, value) };
}

fn error(status: i32) -> Error {
    match status {
        ERR_SEC_USER_CANCELED
        | ERR_SEC_AUTH_FAILED
        | ERR_SEC_INTERACTION_NOT_ALLOWED
        | ERR_SEC_INTERACTION_REQUIRED => Error::Refused,
        ERR_SEC_NOT_AVAILABLE | ERR_SEC_NO_SUCH_KEYCHAIN | ERR_SEC_NO_DEFAULT_KEYCHAIN => {
            Error::Missing
        }
        status => Error::System(format!("the keychain's error {status}")),
    }
}

#[derive(Debug)]
pub(super) struct Place {
    service: String,
    account: String,
    /// The user did not want this program to change the entry. A save asks no more: each refresh
    /// of a token would do so.
    refused: bool,
}

impl Place {
    pub(super) fn new(service: &str, account: &str) -> Self {
        Self {
            service: service.to_owned(),
            account: account.to_owned(),
            refused: false,
        }
    }

    /// What finds the item, and what a new one has.
    fn query(&self) -> Result<Owned, Error> {
        let query = dictionary()?;
        let service = string(&self.service)?;
        let account = string(&self.account)?;
        // SAFETY: a constant of the framework.
        let class = unsafe { kSecClass };
        // SAFETY: as above.
        set(&query, class, unsafe { kSecClassGenericPassword });
        // SAFETY: as above.
        set(&query, unsafe { kSecAttrService }, service.get());
        // SAFETY: as above.
        set(&query, unsafe { kSecAttrAccount }, account.get());
        Ok(query)
    }

    pub(super) fn load(&mut self) -> Result<Option<Vec<u8>>, Error> {
        let query = self.query()?;
        // SAFETY: a constant of the framework.
        let give_data = unsafe { kSecReturnData };
        // SAFETY: as above.
        set(&query, give_data, unsafe { kCFBooleanTrue });
        let mut found = ptr::null();
        // SAFETY: the query is alive, and the result is written through a pointer to a local.
        match unsafe { SecItemCopyMatching(query.get(), &raw mut found) } {
            0 => {}
            ERR_SEC_ITEM_NOT_FOUND => return Ok(None),
            status => return Err(error(status)),
        }
        // Asked for its data and nothing else, one item gives a CFData.
        let found = Owned::new(found)?;
        // SAFETY: a CFData that is alive.
        let length = unsafe { CFDataGetLength(found.get()) };
        // SAFETY: as above.
        let bytes = unsafe { CFDataGetBytePtr(found.get()) };
        let length = usize::try_from(length).unwrap_or(0);
        if bytes.is_null() || length == 0 {
            return Ok(Some(Vec::new()));
        }
        // SAFETY: so many bytes, readable as long as the CFData is alive, which nobody changes.
        Ok(Some(
            unsafe { std::slice::from_raw_parts(bytes, length) }.to_vec(),
        ))
    }

    pub(super) fn may_ask_again(&mut self) {
        self.refused = false;
    }

    pub(super) fn save(&mut self, secret: &[u8]) -> Result<(), Error> {
        if self.refused {
            return Err(Error::Refused);
        }
        let status = self.write(secret)?;
        // Not if nobody could be asked, such as while the screen is locked.
        self.refused = matches!(status, ERR_SEC_USER_CANCELED | ERR_SEC_AUTH_FAILED);
        match status {
            0 => Ok(()),
            status => Err(error(status)),
        }
    }

    /// The system's answer to the last thing that it was asked for.
    fn write(&self, secret: &[u8]) -> Result<i32, Error> {
        let query = self.query()?;
        let secret = data(secret)?;
        let change = dictionary()?;
        // SAFETY: a constant of the framework.
        let value = unsafe { kSecValueData };
        set(&change, value, secret.get());
        // SAFETY: both are alive.
        match unsafe { SecItemUpdate(query.get(), change.get()) } {
            ERR_SEC_ITEM_NOT_FOUND => {}
            status => return Ok(status),
        }
        let label = string(&self.service)?;
        // SAFETY: a constant of the framework.
        set(&query, unsafe { kSecAttrLabel }, label.get());
        set(&query, value, secret.get());
        // SAFETY: the attributes are alive, and nothing is to be returned.
        match unsafe { SecItemAdd(query.get(), ptr::null_mut()) } {
            ERR_SEC_DUPLICATE_ITEM => {
                // Someone was faster.
                let query = self.query()?;
                // SAFETY: both are alive.
                Ok(unsafe { SecItemUpdate(query.get(), change.get()) })
            }
            status => Ok(status),
        }
    }

    pub(super) fn clear(&mut self) -> Result<(), Error> {
        let query = self.query()?;
        // It deletes one at a time, and there may be one in each keychain that is searched.
        for _ in 0..MOST_KEYCHAINS {
            // SAFETY: the query is alive.
            match unsafe { SecItemDelete(query.get()) } {
                0 => {}
                ERR_SEC_ITEM_NOT_FOUND => return Ok(()),
                status => return Err(error(status)),
            }
        }
        Err(Error::System("the entry comes back".to_owned()))
    }
}
