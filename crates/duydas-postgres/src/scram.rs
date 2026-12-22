//! The client's end of SCRAM-SHA-256 (RFC 5802, RFC 7677), as PostgreSQL uses it.
//!
//! The password is not sent, and the server has to prove that it knows it too. There is no
//! channel binding: with TLS, the server's certificate is checked anyway.

use duydas_net::base64;
use duydas_sys::crypto::{self, HmacSha256};

use crate::config::Password;
use crate::error::Error;

pub(crate) const MECHANISM: &str = "SCRAM-SHA-256";

/// Without channel binding, and without a name, which PostgreSQL ignores: it goes by the one that
/// the connection began with.
const HEADER: &str = "n,,";
/// The header in Base64.
const BINDING: &str = "biws";

/// RFC 7677 §4 wants at least so many. With fewer, someone who poses as the server would get what
/// lets passwords be guessed cheaply.
const FEWEST: u32 = 4096;
/// The proof takes this end seconds from here on, and whoever answers in the database's place can
/// ask for it each time.
const MOST: u32 = 1_000_000;

/// Something that the password follows from, or that is as good as it.
struct Secret([u8; 32]);

impl Drop for Secret {
    fn drop(&mut self) {
        crypto::wipe(&mut self.0);
    }
}

/// What the client has said, while the server's first message is missing.
#[derive(Debug)]
pub(crate) struct Begun {
    nonce: String,
}

/// What the server still has to prove.
#[derive(Debug)]
pub(crate) struct Answered {
    server: HmacSha256,
    talk: String,
}

/// Begins, and gives the client's first message.
pub(crate) fn begin() -> Result<(Begun, String), Error> {
    let mut nonce = [0; 18];
    crypto::fill_random(&mut nonce)?;
    Ok(begin_with(base64::encode(&nonce)))
}

fn begin_with(nonce: String) -> (Begun, String) {
    let first = format!("{HEADER}n=,r={nonce}");
    (Begun { nonce }, first)
}

impl Begun {
    /// Reads the server's first message, and gives the client's last.
    pub(crate) fn answer(
        self,
        first: &str,
        password: &Password,
    ) -> Result<(Answered, String), Error> {
        self.answer_as("", first, password)
    }

    fn answer_as(
        self,
        user: &str,
        first: &str,
        password: &Password,
    ) -> Result<(Answered, String), Error> {
        const WRONG: Error = Error::Authentication("a challenge that is none");
        let password = password.as_str();
        // RFC 5802 wants SASLprep, which changes nothing about these.
        if !password.is_ascii() {
            return Err(Error::Config("the password has to be ASCII"));
        }
        // An extension, `m=`, would be in front, and has to be refused if it is not known.
        let mut parts = first.split(',');
        let mut part = |name| parts.next().and_then(|part| part.strip_prefix(name));
        let nonce = part("r=").ok_or(WRONG)?;
        let salt = part("s=").and_then(base64::decode).ok_or(WRONG)?;
        let iterations = part("i=").ok_or(WRONG)?;
        let iterations: u32 = iterations.parse().map_err(|_| WRONG)?;
        let is_longer = nonce.len() > self.nonce.len() && nonce.starts_with(&self.nonce);
        if !is_longer || salt.is_empty() {
            return Err(WRONG);
        }
        if !(FEWEST..=MOST).contains(&iterations) {
            return Err(Error::Authentication(
                "the password is stored with too few iterations, or too many",
            ));
        }

        let salted = crypto::pbkdf2_sha256(password.as_bytes(), &salt, iterations);
        let salted = Secret(salted?);
        let keys = HmacSha256::new(&salted.0)?;
        let mut client = Secret(keys.tag(&[b"Client Key"])?);
        let stored = Secret(crypto::sha256(&client.0)?);
        let own = &self.nonce;
        let last = format!("c={BINDING},r={nonce}");
        let talk = format!("n={user},r={own},{first},{last}");
        let signature = HmacSha256::new(&stored.0)?.tag(&[talk.as_bytes()])?;
        for (byte, with) in client.0.iter_mut().zip(signature) {
            *byte ^= with;
        }
        let proof = base64::encode(&client.0);
        let key = Secret(keys.tag(&[b"Server Key"])?);
        let server = HmacSha256::new(&key.0)?;
        let answered = Answered { server, talk };
        Ok((answered, format!("{last},p={proof}")))
    }
}

impl Answered {
    /// Reads the server's last message. Without an error, it knows the password.
    pub(crate) fn check(self, last: &str) -> Result<(), Error> {
        let proof = last
            .split(',')
            .next()
            .and_then(|part| part.strip_prefix("v="));
        let proof = proof.and_then(base64::decode);
        let proof = proof.and_then(|proof| <[u8; HmacSha256::TAG]>::try_from(proof).ok());
        let known = proof.map(|proof| self.server.verify(&[self.talk.as_bytes()], &proof));
        match known {
            Some(Ok(())) => Ok(()),
            None | Some(Err(crypto::Error::BadTag)) => Err(Error::Authentication(
                "the server does not know the password itself",
            )),
            Some(Err(error)) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn password(text: &str) -> Password {
        Password::new(text.to_owned())
    }

    /// RFC 7677 §3.
    const NONCE: &str = "rOprNGfwEbeRWgbNEkqO";
    const FIRST: &str =
        "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";

    fn answered() -> (Answered, String) {
        let (begun, _) = begin_with(NONCE.to_owned());
        let answer = begun.answer_as("user", FIRST, &password("pencil"));
        answer.expect("an answer")
    }

    #[test]
    fn it_is_as_in_the_standard() {
        let (answered, last) = answered();
        assert_eq!(
            last,
            "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,\
             p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="
        );
        let proof = "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=";
        assert!(answered.check(proof).is_ok());
    }

    #[test]
    fn a_server_has_to_know_the_password() {
        for wrong in [
            "",
            "v=",
            "e=other-error",
            "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G0=",
            "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjk=",
            "6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=",
        ] {
            let checked = answered().0.check(wrong);
            assert!(matches!(checked, Err(Error::Authentication(_))), "{wrong}");
        }
    }

    #[test]
    fn a_challenge_has_to_fit() {
        let any = || {
            let (Begun { nonce }, _) = begin().expect("random bytes");
            nonce
        };
        // `*` stands for the client's nonce, and `#` for a salt: neither is in Base64.
        let answer = |first: &str, password: String| {
            let (begun, _) = begin().expect("random bytes");
            let first = first.replace('*', &begun.nonce).replace('#', &any());
            begun.answer(&first, &Password::new(password)).map(|_| ())
        };
        assert!(answer("r=*d,s=#,i=4096", any()).is_ok());
        // What comes after may be ignored (RFC 5802 §5.1).
        assert!(answer("r=*d,s=#,i=4096,x=y", any()).is_ok());
        for wrong in [
            "",
            "r=*d",
            "r=*d,s=#",
            "r=*,s=#,i=4096",
            "r=#d,s=#,i=4096",
            "r=x*,s=#,i=4096",
            "m=a,r=*d,s=#,i=4096",
            "s=#,r=*d,i=4096",
            "r=*d,s=,i=4096",
            "r=*d,s=#d,i=4096",
            "r=*d,s=#,i=",
            "r=*d,s=#,i=-4096",
            "r=*d,s=#,i=99999999999",
            "r=*d,s=#,i=1",
            "r=*d,s=#,i=4095",
            "r=*d,s=#,i=1000001",
        ] {
            let answered = answer(wrong, any());
            assert!(matches!(answered, Err(Error::Authentication(_))), "{wrong}");
        }
        let answered = answer("r=*d,s=#,i=4096", any() + "ş");
        assert!(matches!(answered, Err(Error::Config(_))));
    }

    #[test]
    fn each_begins_with_its_own_nonce() {
        let (one, first) = begin().expect("random bytes");
        let (other, _) = begin().expect("random bytes");
        assert_ne!(one.nonce, other.nonce);
        assert_eq!(one.nonce.len(), 24);
        assert_eq!(first, format!("n,,n=,r={}", one.nonce));
        assert_eq!(base64::encode(HEADER.as_bytes()), BINDING);
    }
}
