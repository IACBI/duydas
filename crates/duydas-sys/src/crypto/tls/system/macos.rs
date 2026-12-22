//! The Security framework's judgement, as Safari has it. It has rules of its own for certificates,
//! such as how long they may hold.

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use super::judge::{Anchors, Refusal};

type CfRef = *const c_void;

/// `CFArrayCallBacks`, of which only the address is needed.
#[repr(C)]
struct ArrayCallBacks {
    _private: [u8; 0],
}

const UTF8: u32 = 0x0800_0100;

// SecBase.h.
const ERR_SEC_CREATE_CHAIN_FAILED: isize = -25318;
const ERR_SEC_HOST_NAME_MISMATCH: isize = -67602;
const ERR_SEC_TRUST_SETTING_DENY: isize = -67654;
const ERR_SEC_CERTIFICATE_EXPIRED: isize = -67818;
const ERR_SEC_CERTIFICATE_NOT_VALID_YET: isize = -67819;
const ERR_SEC_CERTIFICATE_REVOKED: isize = -67820;
const ERR_SEC_NOT_TRUSTED: isize = -67843;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: ArrayCallBacks;
    fn CFRelease(object: CfRef);
    fn CFDataCreate(allocator: CfRef, bytes: *const u8, length: isize) -> CfRef;
    fn CFDateCreate(allocator: CfRef, at: f64) -> CfRef;
    fn CFArrayCreate(
        allocator: CfRef,
        values: *const CfRef,
        count: isize,
        callbacks: *const ArrayCallBacks,
    ) -> CfRef;
    fn CFStringCreateWithBytes(
        allocator: CfRef,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        external: u8,
    ) -> CfRef;
    fn CFErrorGetCode(error: CfRef) -> isize;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecCertificateCreateWithData(allocator: CfRef, data: CfRef) -> CfRef;
    fn SecPolicyCreateSSL(server: u8, hostname: CfRef) -> CfRef;
    fn SecTrustCreateWithCertificates(
        certificates: CfRef,
        policies: CfRef,
        trust: *mut CfRef,
    ) -> i32;
    fn SecTrustSetVerifyDate(trust: CfRef, date: CfRef) -> i32;
    fn SecTrustSetAnchorCertificates(trust: CfRef, anchors: CfRef) -> i32;
    fn SecTrustSetNetworkFetchAllowed(trust: CfRef, allow: u8) -> i32;
    fn SecTrustEvaluateWithError(trust: CfRef, error: *mut CfRef) -> bool;
}

/// An object of Core Foundation's that is this value's own.
struct Owned(NonNull<c_void>);

impl Owned {
    /// Takes what a function that creates or copies gave, which may be nothing.
    fn new(object: CfRef) -> Option<Self> {
        NonNull::new(object.cast_mut()).map(Self)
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

fn certificate(der: &[u8]) -> Option<Owned> {
    let length = isize::try_from(der.len()).ok()?;
    // SAFETY: the bytes are readable for their length and are copied.
    let data = Owned::new(unsafe { CFDataCreate(ptr::null(), der.as_ptr(), length) })?;
    // SAFETY: the data is alive.
    Owned::new(unsafe { SecCertificateCreateWithData(ptr::null(), data.get()) })
}

fn array(objects: &[Owned]) -> Option<Owned> {
    let values: Vec<CfRef> = objects.iter().map(Owned::get).collect();
    let count = isize::try_from(values.len()).ok()?;
    let callbacks = &raw const kCFTypeArrayCallBacks;
    // SAFETY: there are `count` objects, all alive, which the array retains by these callbacks.
    Owned::new(unsafe { CFArrayCreate(ptr::null(), values.as_ptr(), count, callbacks) })
}

fn string(text: &str) -> Option<Owned> {
    let length = isize::try_from(text.len()).ok()?;
    // SAFETY: the bytes are readable for their length and are copied.
    let string = unsafe { CFStringCreateWithBytes(ptr::null(), text.as_ptr(), length, UTF8, 0) };
    Owned::new(string)
}

pub(super) fn judge(
    anchors: Option<&Anchors>,
    certificates: &[&[u8]],
    name: Option<&str>,
    seconds: i64,
) -> Result<(), Refusal> {
    let (own, others) = certificates.split_first().ok_or(Refusal::Broken)?;
    let mut chain = vec![certificate(own).ok_or(Refusal::Unfit)?];
    // The chain may do without one that the system cannot read.
    chain.extend(others.iter().filter_map(|other| certificate(other)));
    let chain = array(&chain).ok_or(Refusal::Broken)?;
    let name = match name {
        None => None,
        Some(name) => Some(string(name).ok_or(Refusal::Broken)?),
    };
    let name = name.as_ref().map_or(ptr::null(), Owned::get);
    // SAFETY: the name is null or a string that is alive.
    let policy = Owned::new(unsafe { SecPolicyCreateSSL(1, name) }).ok_or(Refusal::Broken)?;
    let mut trust = ptr::null();
    // SAFETY: the certificates and the policy are alive; the trust is written through a pointer
    // to a local.
    let status =
        unsafe { SecTrustCreateWithCertificates(chain.get(), policy.get(), &raw mut trust) };
    let trust = Owned::new(trust).filter(|_| status == 0);
    let trust = trust.ok_or(Refusal::Broken)?;

    // Core Foundation counts from 2001.
    let at = seconds.saturating_sub(978_307_200) as f64;
    // SAFETY: a plain call.
    let date = Owned::new(unsafe { CFDateCreate(ptr::null(), at) }).ok_or(Refusal::Broken)?;
    // SAFETY: both are alive.
    if unsafe { SecTrustSetVerifyDate(trust.get(), date.get()) } != 0 {
        return Err(Refusal::Broken);
    }
    // An intermediate that the server leaves out is not fetched from where its own certificate
    // says, which anyone can write.
    // SAFETY: the trust is alive.
    if unsafe { SecTrustSetNetworkFetchAllowed(trust.get(), 0) } != 0 {
        return Err(Refusal::Broken);
    }
    if let Some(anchors) = anchors {
        let anchors: Option<Vec<Owned>> = anchors.iter().map(|der| certificate(der)).collect();
        let anchors = anchors.and_then(|anchors| array(&anchors));
        let anchors = anchors.ok_or(Refusal::Broken)?;
        // SAFETY: both are alive.
        if unsafe { SecTrustSetAnchorCertificates(trust.get(), anchors.get()) } != 0 {
            return Err(Refusal::Broken);
        }
    }

    let mut error = ptr::null();
    // SAFETY: the trust is alive and nobody else's; the error, or null, is written through a
    // pointer to a local.
    let trusted = unsafe { SecTrustEvaluateWithError(trust.get(), &raw mut error) };
    let error = Owned::new(error);
    if trusted {
        return Ok(());
    }
    let error = error.ok_or(Refusal::Broken)?;
    // SAFETY: the error is alive.
    Err(match unsafe { CFErrorGetCode(error.get()) } {
        ERR_SEC_NOT_TRUSTED | ERR_SEC_CREATE_CHAIN_FAILED | ERR_SEC_TRUST_SETTING_DENY => {
            Refusal::Untrusted
        }
        ERR_SEC_HOST_NAME_MISMATCH => Refusal::WrongName,
        ERR_SEC_CERTIFICATE_EXPIRED => Refusal::Expired,
        ERR_SEC_CERTIFICATE_NOT_VALID_YET => Refusal::NotYetValid,
        ERR_SEC_CERTIFICATE_REVOKED => Refusal::Revoked,
        _ => Refusal::Unfit,
    })
}
