//! The second step of signing in: a code from an app on another device (ADR 0094).

use duydas_proto::requests::{
    Authenticator, ConfirmAuthenticator, NewAuthenticator, RecoveryCodes, RemoveAuthenticator,
};

use crate::secret::{Secret, wipe_text};
use crate::server::{Again, Error};
use crate::session::Session;

#[cfg(test)]
mod tests;

/// No secret, code, or list of codes is longer, by far.
const LONGEST: usize = 512;
const MOST_CODES: usize = 100;

impl Session {
    /// Asks for a secret for the user's authenticator app, in base32. The user needs no code until
    /// [`Self::confirm_authenticator`].
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with `NOT_ALLOWED` if the password is wrong, or `HAS_AUTHENTICATOR`.
    pub fn new_authenticator(&mut self, password: &Secret) -> Result<Secret, Error> {
        let mut new = NewAuthenticator {
            password: password.text().to_owned(),
        };
        let made: Result<Authenticator, _> =
            self.with_token(|server, token| server.make(token, "/v1/authenticator", &new));
        wipe_text(&mut new.password);
        let secret = Secret::new(made?.secret);
        // The user is to type it, or it goes into an address that an app reads.
        let is_base32 = |byte: u8| matches!(byte, b'A'..=b'Z' | b'2'..=b'7');
        if !(16..=LONGEST).contains(&secret.text().len()) || !secret.text().bytes().all(is_base32) {
            return Err(Error::NotDuydas(200));
        }
        Ok(secret)
    }

    /// Has the user need a code from now on, as this one from their app shows that they can. Gives
    /// the recovery codes, which cannot be asked for again.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with `CODE_WRONG`, or `NOT_ALLOWED` if there is nothing to confirm. After
    /// [`Error::NoAnswer`] it may have been done: [`Self::me`] tells. Then nobody knows the
    /// recovery codes.
    pub fn confirm_authenticator(&mut self, code: &Secret) -> Result<Vec<Secret>, Error> {
        let mut confirm = ConfirmAuthenticator {
            code: code.text().to_owned(),
        };
        let path = "/v1/authenticator/confirm";
        let made: Result<RecoveryCodes, _> =
            self.with_token(|server, token| server.make(token, path, &confirm));
        wipe_text(&mut confirm.code);
        let codes: Vec<_> = made?
            .codes
            .into_iter()
            .map(|code| Secret::new(code.code))
            .collect();
        let fits = |code: &Secret| {
            let text = code.text();
            (1..=LONGEST).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_graphic())
        };
        if !(1..=MOST_CODES).contains(&codes.len()) || !codes.iter().all(fits) {
            return Err(Error::NotDuydas(200));
        }
        Ok(codes)
    }

    /// Has the user need no code any more.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] with `NOT_ALLOWED` if the password is wrong, or about the code as in
    /// [`Self::sign_in`].
    pub fn remove_authenticator(&mut self, password: &Secret, code: &Secret) -> Result<(), Error> {
        let mut remove = RemoveAuthenticator {
            password: password.text().to_owned(),
            code: code.text().to_owned(),
        };
        let path = "/v1/authenticator/remove";
        // Once: the code does not hold a second time.
        let done = self
            .with_token(|server, token| server.do_with("POST", token, path, &remove, Again::Never));
        wipe_text(&mut remove.password);
        wipe_text(&mut remove.code);
        done
    }
}
