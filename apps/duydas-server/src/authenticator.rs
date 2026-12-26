//! The second step of signing in (ADR 0094): a code from an app on another device, as RFC 6238
//! makes it, or one of the recovery codes that the user wrote down.

use std::fmt;

use duydas_postgres::{Connection, Error, Isolation, Transaction};
use duydas_sys::crypto::{self, HmacSha1, sha256};

use crate::account::AccountError;
use crate::password::Stored;

/// How long a code is the one that the app shows. Apps take this, SHA-1 and six digits for granted.
const STEP_SECONDS: i64 = 30;
const DIGITS: usize = 6;
/// The length that RFC 4226 recommends.
const SECRET: usize = 20;
/// How many recovery codes there are, and the random bytes in each: too many to guess.
pub const RECOVERY_CODES: usize = 10;
const RECOVERY: usize = 10;

/// After so many wrong codes in a row, only one is looked at in [`PAUSE_MINUTES`].
const WRONG_AT_ONCE: i32 = 10;
const PAUSE_MINUTES: i32 = 15;
/// After so many, none is, until the user comes with a recovery code.
const MOST_WRONG: i32 = 100;

/// Why someone with the right password is not let in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A code is needed, and there was none.
    Needed,
    /// The code is wrong, ran out, or was used before.
    Wrong,
    /// There were too many wrong ones. Only a recovery code is taken now.
    Paused,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Needed => "a code is needed",
            Self::Wrong => "the code is wrong",
            Self::Paused => "there were too many wrong codes",
        })
    }
}

/// A code as someone typed it. It is wiped when it is dropped, and not shown.
pub struct Given(String);

impl Given {
    /// Takes over what was typed. Apps show codes in groups, so spaces and hyphens do not count.
    #[must_use]
    pub fn new(mut typed: String) -> Self {
        let mut plain = String::with_capacity(typed.len());
        plain.extend(typed.chars().filter(|c| !c.is_whitespace() && *c != '-'));
        plain.make_ascii_lowercase();
        wipe(&mut typed);
        Self(plain)
    }

    /// None, for those who do not need one.
    #[must_use]
    pub fn none() -> Self {
        Self(String::new())
    }

    /// The number, if it is a code from the app.
    fn number(&self) -> Option<u32> {
        let is_code = self.0.len() == DIGITS && self.0.bytes().all(|byte| byte.is_ascii_digit());
        is_code.then(|| self.0.parse().ok()).flatten()
    }
}

impl Drop for Given {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl fmt::Debug for Given {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Given(..)")
    }
}

/// A text that only the user may see. It is wiped when it is dropped, and not shown.
pub struct Private(String);

impl Private {
    /// The text itself.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.0
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl fmt::Debug for Private {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Private(..)")
    }
}

fn wipe(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    crypto::wipe(&mut bytes);
}

/// Bytes that are wiped when they are dropped.
struct Bytes<const N: usize>([u8; N]);

impl<const N: usize> Bytes<N> {
    fn random() -> Result<Self, crypto::Error> {
        let mut bytes = Self([0; N]);
        crypto::fill_random(&mut bytes.0)?;
        Ok(bytes)
    }
}

impl<const N: usize> Drop for Bytes<N> {
    fn drop(&mut self) {
        crypto::wipe(&mut self.0);
    }
}

/// Makes a new secret for the user's app and gives it in base32, as the apps take it. It is not
/// needed for signing in until [`turn_on`]. One from before that was not turned on is gone.
///
/// `checked` is what the user's password was checked against.
///
/// # Errors
///
/// - [`AccountError::Changed`] if another password is stored by now, or the user is banned.
/// - [`AccountError::HasAuthenticator`] if there is one that is on.
/// - [`AccountError::Crypto`] or [`AccountError::Database`] if those fail.
pub fn begin(
    connection: &mut Connection,
    user: i64,
    checked: &Stored,
) -> Result<Private, AccountError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    lock(&mut transaction, user, checked)?;
    let secret = Bytes::<SECRET>::random()?;
    let sql = "INSERT INTO authenticators (user_id, secret) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET secret = excluded.secret, wrong = 0
         WHERE NOT authenticators.is_on";
    if transaction.execute(sql, &[user.into(), secret.0.as_slice().into()])? == 0 {
        return Err(AccountError::HasAuthenticator);
    }
    transaction.commit()?;
    Ok(Private(base32(&secret.0)))
}

/// Has the user need a code from now on, as they have shown one from their app. Gives the recovery
/// codes, which nobody can see again. Sessions go on. After [`WRONG_AT_ONCE`] wrong codes the secret
/// is gone: whoever guesses does not have the app, and may not know the password either.
///
/// # Errors
///
/// - [`AccountError::Code`] if the code is wrong.
/// - [`AccountError::Refused`] if there is nothing to turn on, or the user is banned.
/// - [`AccountError::Crypto`] or [`AccountError::Database`] if those fail.
pub fn turn_on(
    connection: &mut Connection,
    user: i64,
    code: &Given,
) -> Result<Vec<Private>, AccountError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // Before the row of the authenticator, as all others do it. Whoever turns it off at this moment
    // would not see that it is on, and take it away without a code.
    let sql = "SELECT 1 FROM users WHERE id = $1 AND banned_at IS NULL FOR NO KEY UPDATE";
    if transaction.query(sql, &[user.into()])?.is_empty() {
        return Err(AccountError::Refused);
    }
    let sql = "SELECT secret, now_step FROM authenticators, LATERAL (
             SELECT floor(extract(epoch FROM clock_timestamp()) / $2::bigint)::bigint AS now_step
         ) AS clock WHERE user_id = $1 AND NOT is_on";
    let values = [user.into(), STEP_SECONDS.into()];
    let read = |row: duydas_postgres::Row<'_>| Ok((Wiped(row.get(0)?), row.get(1)?));
    let found = transaction.query_optional(sql, &values, read)?;
    let (secret, now): (Wiped, i64) = found.ok_or(AccountError::Refused)?;
    let Some(step) = step_of(&secret.0, code, now, 0)? else {
        let sql = "UPDATE authenticators SET wrong = wrong + 1 WHERE user_id = $1";
        transaction.execute(sql, &[user.into()])?;
        let sql = "DELETE FROM authenticators WHERE user_id = $1 AND wrong >= $2::integer";
        transaction.execute(sql, &[user.into(), WRONG_AT_ONCE.into()])?;
        transaction.commit()?;
        return Err(AccountError::Code(Refusal::Wrong));
    };
    let sql = "UPDATE authenticators SET is_on = true, last_step = $2, wrong = 0
         WHERE user_id = $1";
    transaction.execute(sql, &[user.into(), step.into()])?;
    let mut codes = Vec::with_capacity(RECOVERY_CODES);
    for _ in 0..RECOVERY_CODES {
        let code = Bytes::<RECOVERY>::random()?;
        let hash = sha256(&code.0)?;
        let sql = "INSERT INTO recovery_codes (user_id, hash) VALUES ($1, $2)";
        transaction.execute(sql, &[user.into(), hash.as_slice().into()])?;
        codes.push(Private(grouped(&code.0)));
    }
    transaction.commit()?;
    Ok(codes)
}

/// Has the user need no code any more. That takes one, too.
///
/// # Errors
///
/// - [`AccountError::Changed`] if another password is stored by now, or the user is banned.
/// - [`AccountError::Code`] if the code is not right.
/// - [`AccountError::Crypto`] or [`AccountError::Database`] if those fail.
pub fn turn_off(
    connection: &mut Connection,
    user: i64,
    checked: &Stored,
    code: &Given,
) -> Result<(), AccountError> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    lock(&mut transaction, user, checked)?;
    let mut transaction = passed(transaction, user, code)?;
    let sql = "DELETE FROM authenticators WHERE user_id = $1";
    transaction.execute(sql, &[user.into()])?;
    transaction.commit()?;
    Ok(())
}

/// Has a user need no code any more, for the operator. Says whether they did before.
///
/// # Errors
///
/// If the database fails.
pub fn drop_for(connection: &mut Connection, user: i64) -> Result<bool, Error> {
    let mut transaction = connection.begin(Isolation::ReadCommitted)?;
    // First, or this and someone who uses a recovery code could wait for each other.
    let sql = "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE";
    transaction.query(sql, &[user.into()])?;
    let sql = "WITH gone AS (DELETE FROM authenticators WHERE user_id = $1 RETURNING is_on)
         SELECT is_on FROM gone";
    let was_on = transaction.query_optional(sql, &[user.into()], |row| row.get(0))?;
    transaction.commit()?;
    Ok(was_on.unwrap_or(false))
}

/// Takes away a secret of which no code was shown yet, for whoever changes the password: someone who
/// knew the old one may have asked for it. The user's row has to be locked.
pub(crate) fn drop_unshown(transaction: &mut Transaction<'_>, user: i64) -> Result<(), Error> {
    let sql = "DELETE FROM authenticators WHERE user_id = $1 AND NOT is_on";
    transaction.execute(sql, &[user.into()])?;
    Ok(())
}

/// Whether the user needs a code to sign in.
///
/// # Errors
///
/// If the database fails.
pub fn is_on(connection: &mut Connection, user: i64) -> Result<bool, Error> {
    let sql = "SELECT is_on FROM authenticators WHERE user_id = $1";
    let is_on = connection.query_optional(sql, &[user.into()], |row| row.get(0))?;
    Ok(is_on.unwrap_or(false))
}

/// Gives the transaction back if the user needs no code or gave a right one, which is used up then.
/// If not, the transaction is committed with nothing but the count of wrong ones, so whatever was
/// done in it before would stay. The user's row has to be locked, or two could use the same code.
pub(crate) fn passed<'a>(
    mut transaction: Transaction<'a>,
    user: i64,
    code: &Given,
) -> Result<Transaction<'a>, AccountError> {
    match check(&mut transaction, user, code)? {
        None => Ok(transaction),
        Some(refusal) => {
            transaction.commit()?;
            Err(AccountError::Code(refusal))
        }
    }
}

fn check(
    transaction: &mut Transaction<'_>,
    user: i64,
    code: &Given,
) -> Result<Option<Refusal>, AccountError> {
    let sql = "SELECT secret, last_step,
             floor(extract(epoch FROM clock_timestamp()) / $2::bigint)::bigint,
             wrong >= $3::integer OR (wrong >= $4::integer
                 AND wrong_at > clock_timestamp() - $5::integer * interval '1 minute')
         FROM authenticators WHERE user_id = $1 AND is_on";
    let values = [
        user.into(),
        STEP_SECONDS.into(),
        MOST_WRONG.into(),
        WRONG_AT_ONCE.into(),
        PAUSE_MINUTES.into(),
    ];
    let read = |row: duydas_postgres::Row<'_>| {
        Ok((Wiped(row.get(0)?), row.get(1)?, row.get(2)?, row.get(3)?))
    };
    let found: Option<(Wiped, i64, i64, bool)> = transaction.query_optional(sql, &values, read)?;
    let Some((secret, last, now, is_paused)) = found else {
        return Ok(None);
    };
    if code.0.is_empty() {
        return Ok(Some(Refusal::Needed));
    }
    if code.number().is_none() {
        // Those are not counted, as nobody guesses one.
        let is_right = take_recovery(transaction, user, code)?;
        if is_right {
            let sql = "UPDATE authenticators SET wrong = 0 WHERE user_id = $1";
            transaction.execute(sql, &[user.into()])?;
        }
        return Ok((!is_right).then_some(Refusal::Wrong));
    }
    if is_paused {
        return Ok(Some(Refusal::Paused));
    }
    if let Some(step) = step_of(&secret.0, code, now, last)? {
        let sql = "UPDATE authenticators SET last_step = $2, wrong = 0 WHERE user_id = $1";
        transaction.execute(sql, &[user.into(), step.into()])?;
        return Ok(None);
    }
    let sql = "UPDATE authenticators SET wrong = wrong + 1, wrong_at = clock_timestamp()
         WHERE user_id = $1";
    transaction.execute(sql, &[user.into()])?;
    Ok(Some(Refusal::Wrong))
}

fn take_recovery(
    transaction: &mut Transaction<'_>,
    user: i64,
    code: &Given,
) -> Result<bool, AccountError> {
    let Some(bytes) = parse32::<RECOVERY>(&code.0) else {
        return Ok(false);
    };
    let hash = sha256(&bytes.0)?;
    let sql = "DELETE FROM recovery_codes WHERE user_id = $1 AND hash = $2";
    Ok(transaction.execute(sql, &[user.into(), hash.as_slice().into()])? > 0)
}

/// Whoever signs in, changes their password or is banned has this lock too.
fn lock(
    transaction: &mut Transaction<'_>,
    user: i64,
    checked: &Stored,
) -> Result<(), AccountError> {
    let sql = "SELECT 1 FROM users WHERE id = $1 AND password = $2 AND banned_at IS NULL
         FOR NO KEY UPDATE";
    let rows = transaction.query(sql, &[user.into(), checked.as_str().into()])?;
    if rows.is_empty() {
        return Err(AccountError::Changed);
    }
    Ok(())
}

/// Bytes from the database that are wiped when they are dropped.
struct Wiped(Vec<u8>);

impl Drop for Wiped {
    fn drop(&mut self) {
        crypto::wipe(&mut self.0);
    }
}

/// The step after `last` that this is the code of. One before `now` is taken as well, as typing and
/// sending take a while, and one after it, as clocks differ.
fn step_of(secret: &[u8], code: &Given, now: i64, last: i64) -> Result<Option<i64>, crypto::Error> {
    let Some(given) = code.number() else {
        return Ok(None);
    };
    let key = HmacSha1::new(secret)?;
    for step in now - 1..=now + 1 {
        if step > last && code_at(&key, step)? == given {
            return Ok(Some(step));
        }
    }
    Ok(None)
}

/// RFC 4226, section 5.3, with the step in place of the counter (RFC 6238).
fn code_at(key: &HmacSha1, step: i64) -> Result<u32, crypto::Error> {
    let tag = key.tag(&[&step.to_be_bytes()])?;
    let at = usize::from(tag[19] & 15);
    let cut = u32::from_be_bytes([tag[at], tag[at + 1], tag[at + 2], tag[at + 3]]);
    Ok((cut & 0x7fff_ffff) % 10_u32.pow(DIGITS as u32))
}

const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// RFC 4648, section 6, for lengths that need no padding. Apps want capital letters.
fn base32(bytes: &[u8]) -> String {
    let mut text = lower32(bytes);
    text.make_ascii_uppercase();
    text
}

fn lower32(bytes: &[u8]) -> String {
    debug_assert!(bytes.len().is_multiple_of(5));
    let mut text = String::with_capacity(bytes.len() / 5 * 8);
    for five in bytes.as_chunks::<5>().0 {
        let number = five
            .iter()
            .fold(0_u64, |all, &byte| all << 8 | u64::from(byte));
        for place in (0..8).rev() {
            text.push(char::from(ALPHABET[(number >> (5 * place) & 31) as usize]));
        }
    }
    text
}

/// Four letters at a time, as people copy them by hand.
fn grouped(bytes: &[u8]) -> String {
    let text = Private(lower32(bytes));
    let mut grouped = String::with_capacity(text.0.len() + text.0.len() / 4);
    for (place, letter) in text.0.chars().enumerate() {
        if place > 0 && place % 4 == 0 {
            grouped.push('-');
        }
        grouped.push(letter);
    }
    grouped
}

fn parse32<const N: usize>(text: &str) -> Option<Bytes<N>> {
    let mut bytes = Bytes([0; N]);
    if text.len() * 5 != N * 8 {
        return None;
    }
    for (five, eight) in bytes
        .0
        .as_chunks_mut::<5>()
        .0
        .iter_mut()
        .zip(text.as_bytes().as_chunks::<8>().0)
    {
        let mut number = 0_u64;
        for letter in eight {
            let value = ALPHABET.iter().position(|known| known == letter)?;
            number = number << 5 | value as u64;
        }
        five.copy_from_slice(&number.to_be_bytes()[3..]);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238, appendix B, of which six digits are the last ones of its eight.
    #[test]
    fn the_codes_are_those_of_the_standard() {
        let key = HmacSha1::new(b"12345678901234567890").expect("a key");
        for (seconds, eight) in [
            (59, 94_287_082),
            (1_111_111_109, 7_081_804),
            (1_111_111_111, 14_050_471),
            (1_234_567_890, 89_005_924),
            (2_000_000_000, 69_279_037),
            (20_000_000_000, 65_353_130_u32),
        ] {
            let code = code_at(&key, seconds / STEP_SECONDS).expect("a code");
            assert_eq!(code, eight % 1_000_000, "{seconds}");
        }
    }

    #[test]
    fn a_code_holds_for_a_step_before_and_after_and_not_twice() {
        let secret = b"12345678901234567890";
        let key = HmacSha1::new(secret).expect("a key");
        let now = 1_000;
        for (step, last, fits) in [
            (998, 0, false),
            (999, 0, true),
            (1_000, 0, true),
            (1_001, 0, true),
            (1_002, 0, false),
            (1_000, 999, true),
            (1_000, 1_000, false),
            (999, 1_000, false),
            (1_001, 1_000, true),
        ] {
            let code = format!("{:06}", code_at(&key, step).expect("a code"));
            let found = step_of(secret, &Given::new(code), now, last).expect("looked");
            assert_eq!(found, fits.then_some(step), "{step} after {last}");
        }
    }

    /// RFC 4648, section 10, and what is taken from people.
    #[test]
    fn codes_are_written_so_that_people_can_copy_them() {
        assert_eq!(base32(b"fooba"), "MZXW6YTB");
        let bytes = *b"foobafooba";
        let text = grouped(&bytes);
        assert_eq!(text, "mzxw-6ytb-mzxw-6ytb");
        for typed in [&text, " MZXW 6ytb\tmzxw6YTB\n", "mzxw6ytbmzxw6ytb"] {
            let given = Given::new(typed.to_owned());
            assert_eq!(parse32(&given.0).map(|b: Bytes<10>| b.0), Some(bytes));
        }
        for wrong in [
            "",
            "mzxw6ytbmzxw6yt",
            "mzxw6ytbmzxw6ytbb",
            "mzxw6ytbmzxw6yt1",
            "ş",
        ] {
            let given = Given::new(wrong.to_owned());
            assert!(parse32::<10>(&given.0).is_none(), "{wrong}");
        }
        assert_eq!(Given::new(" 012 345 ".to_owned()).number(), Some(12_345));
        for wrong in ["", "12345", "1234567", "+12345", "12345a", "١٢٣"] {
            assert_eq!(Given::new(wrong.to_owned()).number(), None, "{wrong}");
        }
    }

    #[test]
    fn nothing_secret_is_in_the_debug_output() {
        let given = Given::new("123456".to_owned());
        let private = Private("mzxw".to_owned());
        assert_eq!(format!("{given:?} {private:?}"), "Given(..) Private(..)");
    }
}
