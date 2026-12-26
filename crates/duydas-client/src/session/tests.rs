use super::*;
use crate::stand_in::{Asked, Reply, StandIn, answer, refuse};
use duydas_proto::Message;
use duydas_proto::requests::{Channel, Refresh};
use std::sync::Mutex;

type Content = Arc<Mutex<Option<Vec<u8>>>>;

/// A vault that the test can look into, and that can fail.
#[derive(Clone, Default)]
struct Glass {
    content: Content,
    broken: Arc<Mutex<bool>>,
    /// The system has none.
    missing: Arc<Mutex<bool>>,
    /// How often it was told that it may ask again.
    may_ask: Arc<Mutex<u32>>,
    /// Nothing can be saved, but the rest works.
    full: Arc<Mutex<bool>>,
}

impl Glass {
    fn text(&self) -> Option<String> {
        let content = self.content.lock().expect("no panic").clone();
        content.map(|content| String::from_utf8(content).expect("text"))
    }

    fn check(&self) -> Result<(), VaultError> {
        if *self.broken.lock().expect("no panic") {
            return Err(VaultError::Refused);
        }
        if *self.missing.lock().expect("no panic") {
            return Err(VaultError::Missing);
        }
        Ok(())
    }
}

impl Vault for Glass {
    fn load(&mut self) -> Result<Option<Vec<u8>>, VaultError> {
        self.check()?;
        Ok(self.content.lock().expect("no panic").clone())
    }

    fn save(&mut self, content: &[u8]) -> Result<(), VaultError> {
        self.check()?;
        if *self.full.lock().expect("no panic") {
            return Err(VaultError::Other("full".to_owned()));
        }
        *self.content.lock().expect("no panic") = Some(content.to_vec());
        Ok(())
    }

    fn may_ask_again(&mut self) {
        *self.may_ask.lock().expect("no panic") += 1;
    }

    fn clear(&mut self) -> Result<(), VaultError> {
        self.check()?;
        *self.content.lock().expect("no panic") = None;
        Ok(())
    }
}

fn tokens(number: u32, access_for_ms: u32) -> Tokens {
    Tokens {
        access_token: format!("duydas_a_{number}"),
        refresh_token: format!("duydas_r_{number}"),
        access_for_ms,
    }
}

const QUARTER: u32 = 15 * 60 * 1000;

fn channels() -> Channels {
    Channels {
        channels: vec![Channel {
            id: 3,
            name: "genel".to_owned(),
        }],
    }
}

fn password() -> Secret {
    Secret::new("correct horse battery".to_owned())
}

fn signed_in(stand_in: &StandIn, vault: &Glass) -> Session {
    let vault = Box::new(vault.clone());
    Session::sign_in(stand_in.server(), vault, "ada", &password(), None, "laptop")
        .expect("a session")
}

fn resumed(stand_in: &StandIn, vault: &Glass) -> Session {
    let interrupt = Interrupt::new();
    Session::resume(Box::new(vault.clone()), stand_in.trust(), interrupt)
        .expect("a vault")
        .expect("a session")
}

fn refresh_of(asked: &Asked) -> Refresh {
    assert_eq!(asked.line, "POST /v1/sessions/refresh");
    Refresh::decode(&asked.body).expect("a refresh")
}

#[test]
fn a_session_goes_on_after_the_app_ended() {
    let vault = Glass::default();
    let stand_in = StandIn::new(|before, asked| match before {
        0 => answer(200, &tokens(1, QUARTER)),
        2 => {
            assert_eq!(refresh_of(asked).refresh_token, "duydas_r_1");
            answer(200, &tokens(2, QUARTER))
        }
        _ => answer(200, &channels()),
    });
    let mut session = signed_in(&stand_in, &vault);
    assert!(session.is_kept());
    assert_eq!(session.channels().expect("an answer"), channels());
    drop(session);

    let mut session = resumed(&stand_in, &vault);
    assert_eq!(session.user(), "ada");
    assert_eq!(*session.address(), stand_in.address());
    assert_eq!(session.channels().expect("an answer"), channels());
    // The access token is not saved, but the one after it is used as long as it holds.
    assert_eq!(session.channels().expect("an answer"), channels());
    let asked = stand_in.asked.lock().expect("no panic");
    assert_eq!(asked.len(), 5);
    assert_eq!(asked[1].token(), Some("duydas_a_1"));
    assert_eq!(asked[3].token(), Some("duydas_a_2"));
    assert_eq!(asked[4].token(), Some("duydas_a_2"));
}

#[test]
fn a_lost_answer_does_not_end_the_session() {
    let vault = Glass::default();
    let seen = vault.clone();
    let stand_in = StandIn::new(move |before, asked| match before {
        0 => answer(200, &tokens(1, QUARTER)),
        1 | 2 => {
            // What is needed to ask again is in the vault before the server knows of it.
            let refresh = refresh_of(asked);
            let digits: String = refresh.attempt.iter().map(|b| format!("{b:02x}")).collect();
            let saved = seen.text().expect("it is saved");
            assert!(saved.contains(&format!("\nduydas_r_1\n{digits}\n")));
            if before == 1 {
                Reply::Last(Vec::new())
            } else {
                answer(200, &tokens(2, QUARTER))
            }
        }
        _ => answer(200, &channels()),
    });
    drop(signed_in(&stand_in, &vault));
    let mut session = resumed(&stand_in, &vault);
    let lost = session.channels();
    assert!(matches!(lost, Err(Error::NoAnswer)), "{lost:?}");
    drop(session);
    // As after a crash.
    let mut session = resumed(&stand_in, &vault);
    session.channels().expect("an answer");
    let asked = stand_in.asked.lock().expect("no panic");
    assert_eq!(refresh_of(&asked[1]), refresh_of(&asked[2]));
    assert!(vault.text().expect("saved").contains("\nduydas_r_2\n\n"));
}

#[test]
fn each_refresh_has_its_own_number() {
    let vault = Glass::default();
    // These tokens hold for no time at all.
    let stand_in = StandIn::new(|before, asked| {
        if asked.line.starts_with("GET") {
            answer(200, &channels())
        } else {
            answer(200, &tokens(u32::try_from(before).expect("few"), 0))
        }
    });
    let mut session = signed_in(&stand_in, &vault);
    session.channels().expect("an answer");
    session.channels().expect("an answer");
    let asked = stand_in.asked.lock().expect("no panic");
    let (first, second) = (refresh_of(&asked[1]), refresh_of(&asked[3]));
    assert_eq!(first.refresh_token, "duydas_r_0");
    assert_eq!(second.refresh_token, "duydas_r_1");
    assert_eq!((first.attempt.len(), second.attempt.len()), (16, 16));
    assert_ne!(first.attempt, second.attempt);
}

#[test]
fn a_token_that_ran_out_is_replaced() {
    let vault = Glass::default();
    // The first refresh gives a token that ran out already, as after a lost answer.
    let stand_in = StandIn::new(|before, asked| match (before, asked.token()) {
        (_, Some("duydas_a_3")) => answer(200, &channels()),
        (_, Some(_)) => refuse(401, ErrorCode::UNAUTHORIZED, None),
        (0, None) => answer(200, &tokens(1, QUARTER)),
        (2, None) => answer(200, &tokens(2, QUARTER)),
        _ => answer(200, &tokens(3, QUARTER)),
    });
    let mut session = signed_in(&stand_in, &vault);
    assert_eq!(session.channels().expect("an answer"), channels());
    assert_eq!(stand_in.lines().len(), 6);

    // A server that never takes its own tokens is not asked for ever.
    let stand_in = StandIn::new(|_, asked| match asked.token() {
        Some(_) => refuse(401, ErrorCode::UNAUTHORIZED, None),
        None => answer(200, &tokens(1, QUARTER)),
    });
    let mut session = signed_in(&stand_in, &vault);
    let refused = session.channels();
    assert!(matches!(refused, Err(Error::Refused { .. })), "{refused:?}");
    assert_eq!(stand_in.lines().len(), 6);
    assert!(!session.is_over());
}

#[test]
fn a_session_that_goes_on_refreshes_twice_at_most() {
    let vault = Glass::default();
    let stand_in = StandIn::new(|_, asked| match asked.token() {
        Some(_) => refuse(401, ErrorCode::UNAUTHORIZED, None),
        None => answer(200, &tokens(1, QUARTER)),
    });
    drop(signed_in(&stand_in, &vault));
    let refused = resumed(&stand_in, &vault).channels();
    assert!(matches!(refused, Err(Error::Refused { .. })), "{refused:?}");
    let lines = stand_in.lines();
    let refreshes = lines.iter().filter(|line| line.1.ends_with("/refresh"));
    assert_eq!((refreshes.count(), lines.len()), (2, 5));
}

#[test]
fn a_refresh_that_nobody_saw_goes_out_again() {
    let vault = Glass::default();
    let stand_in = StandIn::new(|before, asked| match (before, asked.token()) {
        (0, _) => answer(200, &tokens(1, 0)),
        // The connection from the sign-in ends just now.
        (1, _) => Reply::Last(Vec::new()),
        (_, None) => answer(200, &tokens(2, QUARTER)),
        _ => answer(200, &channels()),
    });
    let mut session = signed_in(&stand_in, &vault);
    session.channels().expect("an answer");
    let asked = stand_in.asked.lock().expect("no panic");
    assert_eq!(refresh_of(&asked[1]), refresh_of(&asked[2]));
    assert_eq!((asked[1].connection, asked[2].connection), (0, 1));
}

#[test]
fn a_token_is_not_used_to_its_last_second() {
    let seconds = Duration::from_secs;
    assert_eq!(used_for(seconds(15 * 60)), seconds(14 * 60));
    assert_eq!(used_for(seconds(120)), seconds(60));
    assert_eq!(used_for(seconds(60)), seconds(30));
    assert_eq!(used_for(seconds(0)), seconds(0));
}

#[test]
fn nobody_comes_back_as_someone_else() {
    let vault = Glass::default();
    let stand_in = StandIn::new(|before, _| {
        let number = u32::try_from(before).expect("few");
        answer(200, &tokens(number, QUARTER))
    });
    drop(signed_in(&stand_in, &vault));
    assert!(vault.text().is_some());
    *vault.full.lock().expect("no panic") = true;
    assert!(!signed_in(&stand_in, &vault).is_kept());
    assert_eq!(vault.text(), None);
}

#[test]
fn a_session_that_the_server_ended_is_over() {
    let vault = Glass::default();
    let stand_in = StandIn::new(|before, _| match before {
        0 => answer(200, &tokens(1, QUARTER)),
        _ => refuse(401, ErrorCode::UNAUTHORIZED, None),
    });
    let mut session = signed_in(&stand_in, &vault);
    for _ in 0..2 {
        let over = session.channels();
        assert!(matches!(over, Err(Error::SignedOut)), "{over:?}");
        assert!(session.is_over());
    }
    assert_eq!(vault.text(), None);
    // Nobody is asked any more.
    assert_eq!(stand_in.lines().len(), 3);
    session.sign_out().expect("it is over anyway");
}

#[test]
fn trouble_does_not_sign_out() {
    let html = || Reply::Say(crate::stand_in::written(401, "text/html", "", b"log in"));
    let replies: [fn() -> Reply; 4] = [
        html,
        || refuse(503, ErrorCode::INTERNAL, Some(1000)),
        || refuse(429, ErrorCode::RATE_LIMITED, Some(1000)),
        || Reply::Last(Vec::new()),
    ];
    for reply in replies {
        let vault = Glass::default();
        let stand_in = StandIn::new(move |before, _| match before {
            0 => answer(200, &tokens(1, 0)),
            _ => reply(),
        });
        let mut session = signed_in(&stand_in, &vault);
        assert!(session.channels().is_err());
        assert!(!session.is_over());
        assert!(
            vault
                .text()
                .expect("it is there")
                .contains("\nduydas_r_1\n")
        );
    }
}

#[test]
fn a_new_password_brings_new_tokens() {
    let vault = Glass::default();
    let stand_in = StandIn::new(|before, asked| match before {
        0 => answer(200, &tokens(1, QUARTER)),
        1 => refuse(403, ErrorCode::NOT_ALLOWED, None),
        2 => answer(200, &tokens(2, QUARTER)),
        _ => {
            assert_eq!(asked.token(), Some("duydas_a_2"));
            answer(200, &channels())
        }
    });
    let mut session = signed_in(&stand_in, &vault);
    let new = Secret::new("a longer one than before".to_owned());
    let refused = session.change_password(&new, &new, None, "laptop");
    let code = ErrorCode::NOT_ALLOWED;
    assert!(
        matches!(refused, Err(Error::Refused { code: got, .. }) if got == code),
        "{refused:?}"
    );
    assert!(vault.text().expect("saved").contains("\nduydas_r_1\n"));
    let changed = session.change_password(&password(), &new, None, "laptop");
    changed.expect("the right one");
    assert!(vault.text().expect("saved").contains("\nduydas_r_2\n"));
    session.channels().expect("an answer");
}

#[test]
fn signing_out_leaves_nothing() {
    let vault = Glass::default();
    let gone = |before, _: &_| match before {
        0 => answer(200, &tokens(1, QUARTER)),
        _ => Reply::Last(b"HTTP/1.1 204 x\r\n\r\n".to_vec()),
    };
    let stand_in = StandIn::new(gone);
    signed_in(&stand_in, &vault).sign_out().expect("told");
    assert_eq!(vault.text(), None);
    assert_eq!(stand_in.lines()[1].1, "DELETE /v1/sessions/current");

    // The server does not get to know, and the session is gone here all the same.
    let stand_in = StandIn::new(|before, _| match before {
        0 => answer(200, &tokens(1, QUARTER)),
        _ => Reply::Last(Vec::new()),
    });
    let untold = signed_in(&stand_in, &vault).sign_out();
    assert!(matches!(untold, Err(Error::NoAnswer)), "{untold:?}");
    assert_eq!(vault.text(), None);

    // Nobody is told that it is gone if it is not.
    let stand_in = StandIn::new(gone);
    let mut session = signed_in(&stand_in, &vault);
    *vault.broken.lock().expect("no panic") = true;
    let left = session.sign_out();
    assert!(matches!(left, Err(Error::Vault(_))), "{left:?}");
}

/// The app may end while the server is told, and that may need new tokens first.
#[test]
fn signing_out_forgets_before_it_tells() {
    let vault = Glass::default();
    let seen = vault.clone();
    let stand_in = StandIn::new(move |before, asked| {
        if before > 0 {
            assert_eq!(seen.text(), None, "{}", asked.line);
        }
        match asked.token() {
            None => answer(200, &tokens(1, 0)),
            Some(_) => answer(204, &Channels::default()),
        }
    });
    let mut session = signed_in(&stand_in, &vault);
    session.forget().expect("forgotten");
    assert!(session.is_over() && !session.is_kept() && session.cache_key().is_none());
    let told = session.tell_server();
    assert!(told.is_ok(), "{told:?}");
    let asked: Vec<_> = stand_in.lines().into_iter().map(|line| line.1).collect();
    assert_eq!(asked[1], "POST /v1/sessions/refresh");
    assert_eq!(asked[2], "DELETE /v1/sessions/current");
    assert_eq!(vault.text(), None);
}

#[test]
fn telling_the_server_leaves_the_next_session_in_the_vault() {
    for refused in [false, true] {
        let vault = Glass::default();
        let stand_in = StandIn::new(move |before, asked| match (before, asked.token()) {
            (0, _) => answer(200, &tokens(1, 0)),
            (_, None) if refused => refuse(401, ErrorCode::UNAUTHORIZED, None),
            (_, None) => answer(200, &tokens(2, QUARTER)),
            _ => answer(204, &Channels::default()),
        });
        let mut session = signed_in(&stand_in, &vault);
        session.forget().expect("forgotten");
        vault.clone().save(b"another").expect("saved");
        session.tell_server().expect("it is over");
        assert_eq!(vault.text().as_deref(), Some("another"));
    }
}

#[test]
fn a_session_does_not_end_with_the_wait_for_it() {
    let stand_in = StandIn::new(|before, _| match before {
        0 => answer(200, &tokens(1, QUARTER)),
        _ => answer(200, &channels()),
    });
    let interrupt = Interrupt::new();
    let server = Server::new(stand_in.address(), stand_in.trust(), interrupt.clone());
    let vault = Box::new(Glass::default());
    let session = Session::sign_in(server, vault, "ada", &password(), None, "laptop");
    let mut session = session.expect("a session");
    session.use_interrupt(&Interrupt::new());
    interrupt.stop();
    session.channels().expect("an answer");
}

#[test]
fn without_a_vault_it_goes_on_until_the_app_ends() {
    let vault = Glass::default();
    *vault.broken.lock().expect("no panic") = true;
    let stand_in = StandIn::new(|_, asked| match asked.token() {
        Some(_) => answer(200, &channels()),
        None => answer(200, &tokens(1, 0)),
    });
    let mut session = signed_in(&stand_in, &vault);
    assert!(!session.is_kept());
    session.channels().expect("an answer");
    *vault.broken.lock().expect("no panic") = false;
    session.channels().expect("an answer");
    assert!(session.is_kept());

    *vault.broken.lock().expect("no panic") = true;
    let interrupt = Interrupt::new();
    let locked = Session::resume(Box::new(vault), stand_in.trust(), interrupt);
    assert!(locked.is_err(), "a locked vault is not an empty one");
}

#[test]
fn where_there_is_no_vault_signing_out_is_done_all_the_same() {
    for (status, done) in [(204, true), (503, false)] {
        let vault = Glass::default();
        *vault.missing.lock().expect("no panic") = true;
        let stand_in = StandIn::new(move |_, asked| match (asked.token(), done) {
            (None, _) => answer(200, &tokens(1, QUARTER)),
            (Some(_), true) => answer(status, &Channels::default()),
            (Some(_), false) => refuse(status, ErrorCode::INTERNAL, None),
        });
        let mut session = signed_in(&stand_in, &vault);
        assert!(!session.is_kept());
        let told = session.sign_out();
        // What the server said is not hidden behind the vault.
        let refused = matches!(told, Err(Error::Refused { .. }));
        assert_eq!((told.is_ok(), refused), (done, !done), "{told:?}");
    }
}

/// The key of the cache is in the vault as long as the session is, and the app must not lose what
/// is kept because of one failure.
#[test]
fn the_key_of_the_cache_is_there_while_the_vault_may_have_it() {
    let vault = Glass::default();
    let stand_in = StandIn::new(|_, asked| match asked.token() {
        None if asked.line.contains("refresh") => refuse(401, ErrorCode::UNAUTHORIZED, None),
        None => answer(200, &tokens(1, 0)),
        Some(_) => answer(200, &channels()),
    });
    let mut session = signed_in(&stand_in, &vault);
    let key = session.cache_key().expect("it is kept").clone();
    assert!(resumed(&stand_in, &vault).cache_key() == Some(&key));
    *vault.broken.lock().expect("no panic") = true;
    let over = session.channels();
    assert!(matches!(over, Err(Error::SignedOut)), "{over:?}");
    // Over is over, though the vault could not be cleared. Signing out tells, and tries again.
    assert!(session.cache_key().is_none());
    assert!(session.saved.key == Key::from_bytes([0; Key::LENGTH]));
    let told = session.sign_out();
    assert!(matches!(told, Err(Error::Vault(_))), "{told:?}");
    *vault.broken.lock().expect("no panic") = false;
    session.sign_out().expect("signed out");
    assert!(vault.content.lock().expect("no panic").is_none());

    // Nobody could open a cache whose key was never saved. If the vault is only closed, it still
    // has whoever was signed in before, whose cache is not to be deleted.
    let before = signed_in(&stand_in, &vault);
    for fails in [&vault.full, &vault.broken] {
        *fails.lock().expect("no panic") = true;
        let session = signed_in(&stand_in, &vault);
        assert!(!session.is_kept() && session.cache_key().is_none());
        *fails.lock().expect("no panic") = false;
    }
    // One change that is not saved does not take it away.
    let mut session = before;
    assert!(session.cache_key().is_some());
    *vault.full.lock().expect("no panic") = true;
    session.save();
    assert!(!session.is_kept() && session.cache_key().is_some());
}

/// The store may only be closed, and have the session again the next time.
#[test]
fn a_vault_that_went_away_is_not_an_empty_one() {
    let vault = Glass::default();
    let stand_in = StandIn::new(|_, asked| match asked.token() {
        None => answer(200, &tokens(1, QUARTER)),
        Some(_) => answer(204, &Channels::default()),
    });
    let mut signed_in = signed_in(&stand_in, &vault);
    let mut resumed = resumed(&stand_in, &vault);
    // Only whoever signs out is asked again about a store that they did not open.
    assert_eq!(*vault.may_ask.lock().expect("no panic"), 0);
    *vault.missing.lock().expect("no panic") = true;
    for session in [&mut signed_in, &mut resumed] {
        let told = session.sign_out();
        let missing = matches!(told, Err(Error::Vault(VaultError::Missing)));
        assert!(missing, "{told:?}");
    }
    assert_eq!(*vault.may_ask.lock().expect("no panic"), 2);
}

#[test]
fn only_what_was_saved_is_read() {
    let saved = Saved {
        address: "chat.example.org:8443".parse().expect("an address"),
        user: "ada".to_owned(),
        refresh: Secret::new("duydas_r_1".to_owned()),
        attempt: Some(*b"0123456789abcde\xff"),
        key: Key::from_bytes([0xc4; 32]),
    };
    let text = saved.write().text().to_owned();
    let start = "duydas 1\nhttps://chat.example.org:8443\nada\nduydas_r_1\n";
    let key = "c4".repeat(32);
    assert_eq!(
        text,
        format!("{start}303132333435363738396162636465ff\n{key}\n")
    );
    let read = Saved::read(text.as_bytes()).expect("it is whole");
    assert_eq!(read.address, saved.address);
    assert_eq!(read.user, "ada");
    assert_eq!(read.refresh, saved.refresh);
    assert_eq!(read.attempt, saved.attempt);
    assert!(read.key == saved.key);
    // Cut off anywhere it is nothing, and does not begin another attempt.
    for end in 0..text.len() {
        assert!(Saved::read(&text.as_bytes()[..end]).is_none(), "{end}");
    }
    for bad in [
        text.replace("duydas 1", "duydas 2"),
        text.replace("https", "http"),
        text.replace("ada", "Ada"),
        text.replace("_r_1", " r 1"),
        text.replace("ff\n", "fg\n"),
        text.replace("ff\n", "+f\n"),
        text.replace("c4\n", "\n"),
        text.replace("c4\n", "c4c4\n"),
        format!("{text}more\n"),
    ] {
        assert!(Saved::read(bad.as_bytes()).is_none(), "{bad}");
    }
}

#[test]
fn secrets_are_not_shown() {
    let vault = Glass::default();
    let stand_in = StandIn::new(|_, _| answer(200, &tokens(1, QUARTER)));
    let session = signed_in(&stand_in, &vault);
    let shown = format!("{session:?} {:?}", password());
    assert!(!shown.contains("duydas_r_") && !shown.contains("duydas_a_"));
    assert!(!shown.contains("horse"));
}
