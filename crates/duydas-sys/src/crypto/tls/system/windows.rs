//! CryptoAPI's judgement, as WinHTTP and Schannel have it: Windows fetches authorities that it
//! trusts and does not have yet, and asks whether the server's certificate was revoked.
//! Nobody untrusted can choose where it connects.

use std::ffi::{c_char, c_void};
use std::ptr::{self, NonNull};

use super::judge::{Anchors, Refusal};

type Handle = *mut c_void;

/// `FILETIME`.
#[repr(C)]
struct FileTime {
    low: u32,
    high: u32,
}

/// `CERT_ENHKEY_USAGE`.
#[repr(C)]
struct Usage {
    count: u32,
    identifiers: *const *const c_char,
}

/// `CERT_USAGE_MATCH`.
#[repr(C)]
struct UsageMatch {
    kind: u32,
    usage: Usage,
}

/// `CERT_CHAIN_PARA`, with its extra fields.
#[repr(C)]
struct ChainPara {
    size: u32,
    usage: UsageMatch,
    issuance: UsageMatch,
    url_timeout: u32,
    check_freshness: i32,
    freshness: u32,
    cache_resync: *const FileTime,
    strong_sign: *const StrongSign,
    strong_sign_flags: u32,
}

/// `CERT_STRONG_SIGN_PARA`.
#[repr(C)]
struct StrongSign {
    size: u32,
    choice: u32,
    identifier: *const c_char,
}

/// `HTTPSPolicyCallbackData`.
#[repr(C)]
struct HttpsPolicy {
    size: u32,
    auth_type: u32,
    checks: u32,
    server_name: *const u16,
}

/// `CERT_CHAIN_POLICY_PARA`.
#[repr(C)]
struct PolicyPara {
    size: u32,
    flags: u32,
    extra: *const c_void,
}

/// `CERT_CHAIN_POLICY_STATUS`.
#[repr(C)]
struct PolicyStatus {
    size: u32,
    error: u32,
    chain: i32,
    element: i32,
    extra: *mut c_void,
}

/// `CERT_CHAIN_ENGINE_CONFIG`.
#[repr(C)]
struct EngineConfig {
    size: u32,
    restricted_root: Handle,
    restricted_trust: Handle,
    restricted_other: Handle,
    additional_count: u32,
    additional: *const Handle,
    flags: u32,
    url_timeout: u32,
    most_cached: u32,
    cycle_modulus: u32,
    exclusive_root: Handle,
    exclusive_people: Handle,
    exclusive_flags: u32,
}

// The values are those of wincrypt.h and winerror.h.
const PROVIDER_MEMORY: usize = 2;
const X509_ASN_ENCODING: u32 = 1;
const ADD_ALWAYS: u32 = 4;
const USAGE_MATCH_TYPE_OR: u32 = 1;
const SERVER_AUTH: &std::ffi::CStr = c"1.3.6.1.5.5.7.3.1";
const STRONG_SIGN_OID_INFO_CHOICE: u32 = 2;
/// SHA-2, with RSA from 2047 bits or ECDSA from 256.
const STRONG_SIGN_OS_1: &std::ffi::CStr = c"1.3.6.1.4.1.311.72.1.1";
const CACHE_END_CERT: u32 = 0x0000_0001;
const DISABLE_AIA: u32 = 0x0000_2000;
const REVOCATION_ACCUMULATIVE_TIMEOUT: u32 = 0x0800_0000;
const REVOCATION_CHECK_END_CERT: u32 = 0x1000_0000;
const POLICY_SSL: usize = 4;
const IGNORE_ALL_REVOCATION_UNKNOWN: u32 = 0x0000_0F00;
const AUTHTYPE_SERVER: u32 = 2;
const IGNORE_CERT_CN_INVALID: u32 = 0x0000_1000;

const TRUST_E_CERT_SIGNATURE: u32 = 0x8009_6004;
const CRYPT_E_REVOKED: u32 = 0x8009_2010;
const CERT_E_EXPIRED: u32 = 0x800B_0101;
const CERT_E_VALIDITYPERIODNESTING: u32 = 0x800B_0102;
const CERT_E_UNTRUSTEDROOT: u32 = 0x800B_0109;
const CERT_E_CHAINING: u32 = 0x800B_010A;
const CERT_E_REVOKED: u32 = 0x800B_010C;
const CERT_E_UNTRUSTEDTESTROOT: u32 = 0x800B_010D;
const CERT_E_CN_NO_MATCH: u32 = 0x800B_010F;
const TRUST_E_EXPLICIT_DISTRUST: u32 = 0x800B_0111;
const CERT_E_UNTRUSTEDCA: u32 = 0x800B_0112;

/// The most that asking about revocation may take in all, which Microsoft recommends.
const REVOCATION_WITHIN: u32 = 10_000;

#[link(name = "crypt32")]
unsafe extern "system" {
    fn CertOpenStore(
        provider: *const c_char,
        encoding: u32,
        provider_handle: usize,
        flags: u32,
        para: *const c_void,
    ) -> Handle;
    fn CertCloseStore(store: Handle, flags: u32) -> i32;
    fn CertAddEncodedCertificateToStore(
        store: Handle,
        encoding: u32,
        encoded: *const u8,
        length: u32,
        disposition: u32,
        context: *mut *const c_void,
    ) -> i32;
    fn CertFreeCertificateContext(context: *const c_void) -> i32;
    fn CertCreateCertificateChainEngine(config: *const EngineConfig, engine: *mut Handle) -> i32;
    fn CertFreeCertificateChainEngine(engine: Handle);
    fn CertGetCertificateChain(
        engine: Handle,
        certificate: *const c_void,
        time: *const FileTime,
        additional: Handle,
        para: *const ChainPara,
        flags: u32,
        reserved: *const c_void,
        chain: *mut *const c_void,
    ) -> i32;
    fn CertFreeCertificateChain(chain: *const c_void);
    fn CertVerifyCertificateChainPolicy(
        policy: *const c_char,
        chain: *const c_void,
        para: *const PolicyPara,
        status: *mut PolicyStatus,
    ) -> i32;
}

/// A store in memory.
struct Store(NonNull<c_void>);

impl Store {
    fn new() -> Result<Self, Refusal> {
        // SAFETY: the provider is one of the constants that stand for a pointer, and takes no
        // other arguments.
        let store = unsafe {
            CertOpenStore(
                ptr::without_provenance(PROVIDER_MEMORY),
                0,
                0,
                0,
                ptr::null(),
            )
        };
        NonNull::new(store).map(Self).ok_or(Refusal::Broken)
    }

    fn add(&self, certificate: &[u8]) -> Result<Certificate, Refusal> {
        let length = u32::try_from(certificate.len()).map_err(|_| Refusal::Broken)?;
        let mut context = ptr::null();
        // SAFETY: the store is open; the certificate is readable for its length and is copied;
        // the context is written through a pointer to a local.
        let added = unsafe {
            CertAddEncodedCertificateToStore(
                self.0.as_ptr(),
                X509_ASN_ENCODING,
                certificate.as_ptr(),
                length,
                ADD_ALWAYS,
                &raw mut context,
            )
        };
        let context = NonNull::new(context.cast_mut()).filter(|_| added != 0);
        context.map(Certificate).ok_or(Refusal::Unfit)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // SAFETY: the store is this value's own, closed once. What was taken from it keeps what
        // it needs.
        unsafe { CertCloseStore(self.0.as_ptr(), 0) };
    }
}

struct Certificate(NonNull<c_void>);

impl Drop for Certificate {
    fn drop(&mut self) {
        // SAFETY: the context is this value's own, freed once.
        unsafe { CertFreeCertificateContext(self.0.as_ptr()) };
    }
}

/// What builds chains, up to these authorities and no others.
struct Engine {
    raw: NonNull<c_void>,
    _anchors: Store,
}

impl Engine {
    fn new(anchors: &Anchors) -> Result<Self, Refusal> {
        let store = Store::new()?;
        for anchor in anchors {
            store.add(anchor)?;
        }
        let config = EngineConfig {
            size: size_of::<EngineConfig>() as u32,
            restricted_root: ptr::null_mut(),
            restricted_trust: ptr::null_mut(),
            restricted_other: ptr::null_mut(),
            additional_count: 0,
            additional: ptr::null(),
            flags: 0,
            url_timeout: 0,
            most_cached: 0,
            cycle_modulus: 0,
            exclusive_root: store.0.as_ptr(),
            exclusive_people: ptr::null_mut(),
            exclusive_flags: 0,
        };
        let mut raw = ptr::null_mut();
        // SAFETY: the configuration is whole and says its size, and the store in it is open; the
        // engine is written through a pointer to a local.
        let made = unsafe { CertCreateCertificateChainEngine(&raw const config, &raw mut raw) };
        let raw = NonNull::new(raw).filter(|_| made != 0);
        Ok(Self {
            raw: raw.ok_or(Refusal::Broken)?,
            _anchors: store,
        })
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: the engine is this value's own, freed once, before its store.
        unsafe { CertFreeCertificateChainEngine(self.raw.as_ptr()) };
    }
}

struct Chain(NonNull<c_void>);

impl Drop for Chain {
    fn drop(&mut self) {
        // SAFETY: the chain is this value's own, freed once.
        unsafe { CertFreeCertificateChain(self.0.as_ptr()) };
    }
}

/// Seconds since 1970 as 100 ns since 1601, and the nearest there is for a time outside of that.
fn file_time(seconds: i64) -> FileTime {
    const FROM_1601: i64 = 11_644_473_600;
    let ticks = seconds
        .saturating_add(FROM_1601)
        .max(0)
        .saturating_mul(10_000_000)
        .cast_unsigned();
    FileTime {
        low: ticks as u32,
        high: (ticks >> 32) as u32,
    }
}

pub(super) fn judge(
    anchors: Option<&Anchors>,
    certificates: &[&[u8]],
    name: Option<&str>,
    seconds: i64,
) -> Result<(), Refusal> {
    let (own, others) = certificates.split_first().ok_or(Refusal::Broken)?;
    let store = Store::new()?;
    let own = store.add(own)?;
    for other in others {
        // The chain may do without one that Windows cannot read.
        let _ = store.add(other);
    }
    let engine = anchors.map(Engine::new).transpose()?;
    // Asking about revocation goes to the addresses that the certificate names, so it has to be
    // trusted first.
    let ask = REVOCATION_CHECK_END_CERT | REVOCATION_ACCUMULATIVE_TIMEOUT;
    for revocation in [0, ask] {
        check(
            &build(engine.as_ref(), &own, &store, seconds, revocation)?,
            name,
        )?;
    }
    Ok(())
}

fn build(
    engine: Option<&Engine>,
    own: &Certificate,
    store: &Store,
    seconds: i64,
    revocation: u32,
) -> Result<Chain, Refusal> {
    let usages = [SERVER_AUTH.as_ptr()];
    let strong = StrongSign {
        size: size_of::<StrongSign>() as u32,
        choice: STRONG_SIGN_OID_INFO_CHOICE,
        identifier: STRONG_SIGN_OS_1.as_ptr(),
    };
    let para = ChainPara {
        size: size_of::<ChainPara>() as u32,
        usage: UsageMatch {
            kind: USAGE_MATCH_TYPE_OR,
            usage: Usage {
                count: 1,
                identifiers: usages.as_ptr(),
            },
        },
        issuance: UsageMatch {
            kind: 0,
            usage: Usage {
                count: 0,
                identifiers: ptr::null(),
            },
        },
        url_timeout: REVOCATION_WITHIN,
        check_freshness: 0,
        freshness: 0,
        cache_resync: ptr::null(),
        strong_sign: &raw const strong,
        strong_sign_flags: 0,
    };
    let time = file_time(seconds);
    let mut chain = ptr::null();
    // SAFETY: the engine is null, for the user's own, or alive, as are the certificate and the
    // store; the parameters are whole, say their size, and point to lists and strings that
    // outlive the call; the chain is written through a pointer to a local.
    let built = unsafe {
        CertGetCertificateChain(
            engine.map_or(ptr::null_mut(), |engine| engine.raw.as_ptr()),
            own.0.as_ptr(),
            &raw const time,
            store.0.as_ptr(),
            &raw const para,
            // An intermediate that the server leaves out is not fetched from where its own
            // certificate says, which anyone can write.
            CACHE_END_CERT | DISABLE_AIA | revocation,
            ptr::null(),
            &raw mut chain,
        )
    };
    let chain = NonNull::new(chain.cast_mut()).filter(|_| built != 0);
    chain.map(Chain).ok_or(Refusal::Broken)
}

fn check(chain: &Chain, name: Option<&str>) -> Result<(), Refusal> {
    let name: Option<Vec<u16>> = name.map(|name| name.encode_utf16().chain([0]).collect());
    let https = HttpsPolicy {
        size: size_of::<HttpsPolicy>() as u32,
        auth_type: AUTHTYPE_SERVER,
        checks: if name.is_some() {
            0
        } else {
            IGNORE_CERT_CN_INVALID
        },
        server_name: name.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
    };
    let para = PolicyPara {
        size: size_of::<PolicyPara>() as u32,
        // Browsers go on too if nobody can say whether a certificate was revoked: otherwise a
        // server of the authority's that does not answer would take the others with it.
        flags: IGNORE_ALL_REVOCATION_UNKNOWN,
        extra: (&raw const https).cast(),
    };
    let mut status = PolicyStatus {
        size: size_of::<PolicyStatus>() as u32,
        error: 0,
        chain: 0,
        element: 0,
        extra: ptr::null_mut(),
    };
    // SAFETY: the policy is one of the constants that stand for a pointer; the chain is alive; the
    // parameters are whole, say their sizes, and point to what outlives the call; the status is a
    // local that says its size.
    let checked = unsafe {
        CertVerifyCertificateChainPolicy(
            ptr::without_provenance(POLICY_SSL),
            chain.0.as_ptr(),
            &raw const para,
            &raw mut status,
        )
    };
    if checked == 0 {
        return Err(Refusal::Broken);
    }
    match status.error {
        0 => Ok(()),
        CERT_E_UNTRUSTEDROOT
        | CERT_E_UNTRUSTEDCA
        | CERT_E_UNTRUSTEDTESTROOT
        | CERT_E_CHAINING
        | TRUST_E_CERT_SIGNATURE
        | TRUST_E_EXPLICIT_DISTRUST => Err(Refusal::Untrusted),
        CERT_E_CN_NO_MATCH => Err(Refusal::WrongName),
        CERT_E_EXPIRED | CERT_E_VALIDITYPERIODNESTING => Err(Refusal::Expired),
        CRYPT_E_REVOKED | CERT_E_REVOKED => Err(Refusal::Revoked),
        _ => Err(Refusal::Unfit),
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use super::*;

    /// Sizes and places as the Windows SDK's compiler has them, for 64 bits and for 32.
    #[test]
    fn structures_are_laid_out_as_in_the_sdk() {
        let expected = if size_of::<usize>() == 8 {
            [96, 24, 56, 88, 16, 24, 16, 16, 24, 4, 88, 64]
        } else {
            [52, 12, 28, 48, 12, 16, 12, 12, 20, 4, 52, 40]
        };
        let ours = [
            size_of::<ChainPara>(),
            offset_of!(ChainPara, usage.usage.identifiers),
            offset_of!(ChainPara, url_timeout),
            offset_of!(ChainPara, strong_sign_flags),
            size_of::<StrongSign>(),
            size_of::<HttpsPolicy>(),
            offset_of!(HttpsPolicy, server_name),
            size_of::<PolicyPara>(),
            size_of::<PolicyStatus>(),
            offset_of!(PolicyStatus, error),
            size_of::<EngineConfig>(),
            offset_of!(EngineConfig, exclusive_root),
        ];
        assert_eq!(ours, expected);
    }

    #[test]
    fn times_are_those_of_windows() {
        for (seconds, ticks) in [
            (0, 116_444_736_000_000_000),
            (-11_644_473_600, 0),
            (i64::MIN, 0),
            (1_797_940_800, 134_424_144_000_000_000),
            (i64::MAX, i64::MAX.cast_unsigned()),
        ] {
            let time = file_time(seconds);
            assert_eq!(u64::from(time.high) << 32 | u64::from(time.low), ticks);
        }
    }
}
