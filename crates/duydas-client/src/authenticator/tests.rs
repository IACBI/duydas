use duydas_proto::Message;
use duydas_proto::requests::{ChangePassword, RecoveryCode, SignIn};

use super::*;
use crate::manage::tests::{done, session, tokens};
use crate::session::Memory;
use crate::stand_in::{Reply, StandIn, answer};

const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

fn text(text: &str) -> Secret {
    Secret::new(text.to_owned())
}

#[test]
fn codes_go_where_the_server_looks_for_them() {
    let stand_in = StandIn::new(|_, asked| match &*asked.line {
        "POST /v1/sessions" => {
            let sent = SignIn::decode(&asked.body).expect("a request");
            assert_eq!((&*sent.device, &*sent.code), ("laptop", "123456"));
            tokens()
        }
        "POST /v1/authenticator" => {
            let sent = NewAuthenticator::decode(&asked.body).expect("a request");
            assert_eq!(sent.password, "one");
            let secret = SECRET.to_owned();
            answer(200, &Authenticator { secret })
        }
        "POST /v1/authenticator/confirm" => {
            let sent = ConfirmAuthenticator::decode(&asked.body).expect("a request");
            assert_eq!(sent.code, "234567");
            recovery(&["mzxw-6ytb-mzxw-6ytb", "b"])
        }
        "POST /v1/authenticator/remove" => {
            let sent = RemoveAuthenticator::decode(&asked.body).expect("a request");
            assert_eq!((&*sent.password, &*sent.code), ("one", "345678"));
            done()
        }
        "POST /v1/password" => {
            let sent = ChangePassword::decode(&asked.body).expect("a request");
            let passwords = (&*sent.old_password, &*sent.new_password);
            assert_eq!((passwords, &*sent.code), (("one", "two"), "456789"));
            tokens()
        }
        line => panic!("{line}"),
    });
    let vault = Box::new(Memory::default());
    let code = text("123456");
    let server = stand_in.server();
    let session = Session::sign_in(server, vault, "ada", &text("one"), Some(&code), "laptop");
    let mut session = session.expect("a session");
    let secret = session.new_authenticator(&text("one")).expect("a secret");
    assert_eq!(secret.text(), SECRET);
    let codes = session.confirm_authenticator(&text("234567"));
    let codes = codes.expect("codes");
    assert_eq!((codes.len(), codes[0].text()), (2, "mzxw-6ytb-mzxw-6ytb"));
    session
        .remove_authenticator(&text("one"), &text("345678"))
        .expect("removed");
    session
        .change_password(&text("one"), &text("two"), Some(&text("456789")), "laptop")
        .expect("changed");
}

/// The app shows these as they are, and makes an address of the secret.
#[test]
fn what_cannot_be_a_secret_or_a_code_is_refused() {
    let with = |reply: fn() -> Reply| {
        StandIn::new(move |before, _| if before == 0 { tokens() } else { reply() })
    };
    let secrets: [fn() -> Reply; 4] = [
        || answer(200, &Authenticator::default()),
        || made("GEZDGNBVGY3TQOJ"),
        || made("GEZDGNBVGY3TQOJQ&issuer=x"),
        || made(&"A".repeat(513)),
    ];
    for reply in secrets {
        let stand_in = with(reply);
        let got = session(&stand_in).new_authenticator(&text("one"));
        assert!(matches!(got, Err(Error::NotDuydas(200))), "{got:?}");
    }
    let codes: [fn() -> Reply; 5] = [
        || recovery(&[]),
        || recovery(&["mzxw", ""]),
        || recovery(&["mzxw 6ytb"]),
        || recovery(&[&"a".repeat(513)]),
        || recovery(&["mzxw"; 101]),
    ];
    for reply in codes {
        let stand_in = with(reply);
        let got = session(&stand_in).confirm_authenticator(&text("123456"));
        assert!(matches!(got, Err(Error::NotDuydas(200))), "{got:?}");
    }
}

fn made(secret: &str) -> Reply {
    let secret = secret.to_owned();
    answer(200, &Authenticator { secret })
}

fn recovery(codes: &[&str]) -> Reply {
    let codes = codes.iter().map(|&code| RecoveryCode {
        code: code.to_owned(),
    });
    let codes = codes.collect();
    answer(200, &RecoveryCodes { codes })
}
