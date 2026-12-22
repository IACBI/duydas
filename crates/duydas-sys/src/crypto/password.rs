//! Passwords, hashed with Argon2id (RFC 9106) from libsodium (ADR 0068).
//!
//! What is stored is a text such as `$argon2id$v=19$m=19456,t=2,p=1$…$…`, which has the cost and
//! the salt in it. So the cost can be raised later, and the passwords from before still work.

use std::ffi::{CString, c_char};
use std::sync::Once;

use super::{Error, fill_random, init};

const SALT: usize = 16;
const HASH: usize = 32;
/// How long the salt and the hash are in Base64 without padding.
const SALT_TEXT: usize = (SALT * 4).div_ceil(3);
const HASH_TEXT: usize = (HASH * 4).div_ceil(3);
/// Longer than any text it makes: the cost has at most 10 digits for each number.
const LONGEST: usize = 128;

// crypto/argon2.c.
unsafe extern "C" {
    fn duydas_argon2_init();
    fn duydas_argon2id_hash(
        passes: u32,
        memory_kib: u32,
        password: *const u8,
        password_length: usize,
        salt: *const u8,
        salt_length: usize,
        hash_length: usize,
        encoded: *mut c_char,
        encoded_size: usize,
    ) -> i32;
    fn duydas_argon2id_verify(
        encoded: *const c_char,
        password: *const u8,
        password_length: usize,
    ) -> i32;
    safe fn duydas_argon2_mismatch() -> i32;
    safe fn duydas_argon2_no_memory() -> i32;
}

/// What it takes to try one password. Whoever has the stored hashes has to pay it for each guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    /// The memory, in KiB: 8 at least.
    pub memory_kib: u32,
    /// How often the memory is gone through: once at least.
    pub passes: u32,
}

impl Cost {
    fn prefix(self) -> String {
        let Self { memory_kib, passes } = self;
        format!("$argon2id$v=19$m={memory_kib},t={passes},p=1$")
    }

    /// The cost in a text that [`hash`] made.
    fn of(stored: &str) -> Option<Self> {
        let numbers = stored.strip_prefix("$argon2id$v=19$m=")?;
        let (memory_kib, rest) = numbers.split_once(",t=")?;
        let (passes, rest) = rest.split_once(",p=1$")?;
        let (salt, hash) = rest.split_once('$')?;
        // libsodium takes other lengths too. A hash that was cut would then be a wrong password.
        if (salt.len(), hash.len()) != (SALT_TEXT, HASH_TEXT) {
            return None;
        }
        let cost = Self {
            memory_kib: memory_kib.parse().ok()?,
            passes: passes.parse().ok()?,
        };
        // Numbers can be written in more ways than one.
        stored.starts_with(&cost.prefix()).then_some(cost)
    }
}

/// The text to store for `password`, with a salt of its own.
///
/// It takes as long and as much memory as `cost` says, so it is not for a thread that others wait
/// for.
///
/// # Errors
///
/// [`Error::InvalidArgument`] if the cost is out of range or the password has more than 4 GiB, and
/// [`Error::InsufficientMemory`] if the system does not give the memory. Linux may give it and end
/// the process later, when it is used.
pub fn hash(password: &[u8], cost: Cost) -> Result<String, Error> {
    let mut salt = [0; SALT];
    fill_random(&mut salt)?;
    hash_with(password, &salt, cost)
}

fn hash_with(password: &[u8], salt: &[u8], cost: Cost) -> Result<String, Error> {
    start()?;
    let mut encoded = [0_u8; LONGEST];
    // SAFETY: the pointers and lengths of the password, the salt and the text are the slices' own,
    // and the text is a local that is writable for its length.
    let status = unsafe {
        duydas_argon2id_hash(
            cost.passes,
            cost.memory_kib,
            password.as_ptr(),
            password.len(),
            salt.as_ptr(),
            salt.len(),
            HASH,
            encoded.as_mut_ptr().cast(),
            encoded.len(),
        )
    };
    check(status)?;
    let text = encoded.split(|&byte| byte == 0).next().unwrap_or_default();
    Ok(String::from_utf8_lossy(text).into_owned())
}

/// Whether `password` is the one that `stored` was made from. It takes what [`hash`] took then,
/// but no more than `most`: a damaged text must not take all the memory, or hours.
///
/// # Errors
///
/// [`Error::InvalidArgument`] if `stored` is not a text from [`hash`], if it asks for more memory
/// or more passes than `most`, or if the password has more than 4 GiB. For
/// [`Error::InsufficientMemory`], see [`hash`]. Neither says anything about the password.
pub fn verify(stored: &str, password: &[u8], most: Cost) -> Result<bool, Error> {
    let cost = Cost::of(stored).ok_or(Error::InvalidArgument)?;
    if cost.memory_kib > most.memory_kib || cost.passes > most.passes {
        return Err(Error::InvalidArgument);
    }
    is_from(stored, password)
}

fn is_from(stored: &str, password: &[u8]) -> Result<bool, Error> {
    start()?;
    let stored = CString::new(stored).map_err(|_| Error::InvalidArgument)?;
    // SAFETY: the text ends with a NUL and lives until the call returns, and the password's
    // pointer and length are the slice's own.
    let status =
        unsafe { duydas_argon2id_verify(stored.as_ptr(), password.as_ptr(), password.len()) };
    if status == duydas_argon2_mismatch() {
        return Ok(false);
    }
    check(status).map(|()| true)
}

/// Whether `stored` was made with `cost`. If not, it should be made anew the next time the
/// password is there.
#[must_use]
pub fn is_made_with(stored: &str, cost: Cost) -> bool {
    Cost::of(stored) == Some(cost)
}

fn start() -> Result<(), Error> {
    static ONCE: Once = Once::new();
    init()?;
    // SAFETY: once in the process, and before every other call, as each starts here.
    ONCE.call_once(|| unsafe { duydas_argon2_init() });
    Ok(())
}

fn check(status: i32) -> Result<(), Error> {
    match status {
        0 => Ok(()),
        status if status == duydas_argon2_no_memory() => Err(Error::InsufficientMemory),
        _ => Err(Error::InvalidArgument),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    const SMALL: Cost = Cost {
        memory_kib: 256,
        passes: 2,
    };

    /// The test vectors of the reference implementation (`src/test.c`, version 0x13), but for the
    /// one with two lanes, which this does not take, and the one with 256 MiB.
    #[test]
    fn it_hashes_as_the_reference_does() {
        for (passes, memory_kib, password, salt, end) in [
            (
                2,
                65536,
                "password",
                "somesalt",
                "c29tZXNhbHQ$CTFhFdXPJO1aFaMaO6Mm5c8y7cJHAph8ArZWb2GRPPc",
            ),
            (
                2,
                256,
                "password",
                "somesalt",
                "c29tZXNhbHQ$nf65EOgLrQMR/uIPnA4rEsF5h7TKyQwu9U1bMCHGi/4",
            ),
            (
                1,
                65536,
                "password",
                "somesalt",
                "c29tZXNhbHQ$9qWtwbpyPd3vm1rB1GThgPzZ3/ydHL92zKL+15XZypg",
            ),
            (
                4,
                65536,
                "password",
                "somesalt",
                "c29tZXNhbHQ$kCXUjmjvc5XMqQedpMTsOv+zyJEf5PhtGiUghW9jFyw",
            ),
            (
                2,
                65536,
                "differentpassword",
                "somesalt",
                "c29tZXNhbHQ$C4TWUs9rDEvq7w3+J4umqA32aWKB1+DSiRuBfYxFj94",
            ),
            (
                2,
                65536,
                "password",
                "diffsalt",
                "ZGlmZnNhbHQ$vfMrBczELrFdWP0ZsfhWsRPaHppYdP3MVEMIVlqoFBw",
            ),
        ] {
            let cost = Cost { memory_kib, passes };
            let text = hash_with(password.as_bytes(), salt.as_bytes(), cost).expect("a hash");
            assert_eq!(text, cost.prefix() + end);
            // The salts are shorter than those that `verify` takes.
            assert_eq!(is_from(&text, password.as_bytes()), Ok(true));
        }
    }

    #[test]
    fn only_the_password_itself_fits() {
        let stored = hash("şifre 🔑".as_bytes(), SMALL).expect("a hash");
        assert_eq!(verify(&stored, "şifre 🔑".as_bytes(), SMALL), Ok(true));
        for other in ["", "şifre", "şifre 🔑 ", "Şifre 🔑", "şifre 🔑\0"] {
            assert_eq!(
                verify(&stored, other.as_bytes(), SMALL),
                Ok(false),
                "{other:?}"
            );
        }
        // What comes after a NUL counts, and nothing and much are passwords too.
        for password in [&b"a\0b"[..], b"", &[0xff; 100_000]] {
            let stored = hash(password, SMALL).expect("a hash");
            assert_eq!(verify(&stored, password, SMALL), Ok(true));
            assert_eq!(verify(&stored, b"a\0c", SMALL), Ok(false));
        }
    }

    #[test]
    fn each_has_a_salt_of_its_own() {
        let [one, two] = [(); 2].map(|()| hash(b"ayn\xc4\xb1", SMALL).expect("a hash"));
        assert_ne!(one, two);
        let parts: Vec<_> = one.split('$').collect();
        assert_eq!(
            (parts.len(), parts[4].len(), parts[5].len()),
            (6, SALT_TEXT, HASH_TEXT)
        );
    }

    #[test]
    fn the_cost_is_known_from_the_text() {
        let stored = hash(b"x", SMALL).expect("a hash");
        assert!(is_made_with(&stored, SMALL));
        for (memory_kib, passes) in [(256, 3), (512, 2), (25, 2), (2560, 2)] {
            assert!(!is_made_with(&stored, Cost { memory_kib, passes }));
        }
        assert!(!is_made_with("", SMALL));
        let longest = Cost {
            memory_kib: u32::MAX,
            passes: u32::MAX,
        };
        assert!(longest.prefix().len() + SALT_TEXT + 1 + HASH_TEXT < LONGEST);
    }

    #[test]
    fn what_makes_no_sense_is_an_error_and_not_a_wrong_password() {
        let good = hash(b"x", SMALL).expect("a hash");
        let cut = &good[..good.len() - 1];
        // Base64 that libsodium reads, and would find to be another hash.
        let start = &good[..good.len() - HASH_TEXT];
        let hash_of = |length| start.to_owned() + &"A".repeat(length);
        let short_salt = SMALL.prefix() + "AAAAAAAAAAA$" + &"A".repeat(HASH_TEXT);
        for stored in [
            "",
            "x",
            "$argon2id$",
            cut,
            &hash_of(22),
            &hash_of(HASH_TEXT - 1),
            &hash_of(HASH_TEXT + 1),
            &hash_of(2 * HASH_TEXT),
            &short_salt,
            &good.replace("argon2id", "argon2i"),
            &good.replace("v=19", "v=16"),
            &good.replace("p=1", "p=2"),
            &good.replace("m=256", "m=0256"),
            &good.replace("m=256", "m=+256"),
            &good.replace("m=256", "m=0"),
            &good.replace("m=256", "m=99999999999"),
            &good.replace("t=2", "t=0"),
            &format!("{good}$"),
            &format!("{good}\0"),
        ] {
            assert_eq!(
                verify(stored, b"x", SMALL),
                Err(Error::InvalidArgument),
                "{stored:?}"
            );
        }
        // What asks for more is refused before it takes anything.
        for more in [
            "m=257,t=2",
            "m=4294967295,t=2",
            "m=256,t=3",
            "m=8,t=4294967295",
        ] {
            let stored = good.replace("m=256,t=2", more);
            assert_eq!(verify(&stored, b"x", SMALL), Err(Error::InvalidArgument));
        }
        let more = Cost {
            memory_kib: 257,
            passes: 3,
        };
        assert_eq!(verify(&good, b"x", more), Ok(true));
        for (memory_kib, passes) in [(7, 1), (0, 1), (8, 0)] {
            let cost = Cost { memory_kib, passes };
            assert_eq!(hash(b"x", cost), Err(Error::InvalidArgument), "{cost:?}");
        }
        let least = Cost {
            memory_kib: 8,
            passes: 1,
        };
        assert!(hash(b"x", least).is_ok());
    }

    #[test]
    fn several_threads_hash_at_once() {
        thread::scope(|scope| {
            for n in 0..8_u8 {
                scope.spawn(move || {
                    for _ in 0..20 {
                        let stored = hash(&[n], SMALL).expect("a hash");
                        assert_eq!(verify(&stored, &[n], SMALL), Ok(true));
                        assert_eq!(verify(&stored, &[n + 1], SMALL), Ok(false));
                    }
                });
            }
        });
    }
}
