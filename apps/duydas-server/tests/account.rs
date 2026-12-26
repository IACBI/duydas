//! Accounts and sessions against a real PostgreSQL (ADR 0069), as in `store.rs`.

mod common;

use std::thread;
use std::time::{Duration, Instant};

use common::{PATIENCE, in_database, open, waiting};
use duydas_postgres::{Connection, Isolation};
use duydas_server::account::{
    self, AccountError, Attempt, Begun, Kind, MOST_SESSIONS, Token, Tokens,
};
use duydas_server::authenticator::Given;
use duydas_server::password::Stored;

fn stored(text: &str) -> Stored {
    Stored::new(text.to_owned())
}

fn sign_in(connection: &mut Connection, user: i64, password: &str) -> Result<Begun, AccountError> {
    account::sign_in(
        connection,
        user,
        &stored(password),
        None,
        &Given::none(),
        "telefon",
    )
}

fn change(connection: &mut Connection, user: i64, old: &str) -> Result<Begun, AccountError> {
    account::change_password(
        connection,
        user,
        &stored(old),
        &stored("two"),
        &Given::none(),
        "telefon",
    )
}

fn ada(connection: &mut Connection) -> (i64, Tokens) {
    let user = account::create(connection, "ada", &stored("one")).expect("a user");
    let begun = sign_in(connection, user, "one").expect("signed in");
    assert!(begun.ended.is_empty());
    (user, begun.tokens)
}

/// The numbers of two attempts.
const FIRST: u8 = 1;
const SECOND: u8 = 2;

fn attempt(number: u8) -> Attempt {
    Attempt::new([number; 16])
}

fn next(connection: &mut Connection, tokens: &Tokens, number: u8) -> Tokens {
    account::refresh(connection, &tokens.refresh, &attempt(number)).expect("new ones")
}

fn reused(connection: &mut Connection, tokens: &Tokens, number: u8) {
    let result = account::refresh(connection, &tokens.refresh, &attempt(number));
    let session = tokens.refresh.session();
    assert!(
        matches!(result, Err(AccountError::Reused(id)) if id == session),
        "{result:?}"
    );
    assert_eq!(sessions(connection), 0);
}

fn holds(connection: &mut Connection, tokens: &Tokens, user: i64) {
    assert_eq!(
        account::user_of(connection, &tokens.access)
            .expect("held")
            .user,
        user
    );
}

fn refused<T: std::fmt::Debug>(result: Result<T, AccountError>) {
    assert!(matches!(result, Err(AccountError::Refused)), "{result:?}");
}

fn changed<T: std::fmt::Debug>(result: Result<T, AccountError>) {
    assert!(matches!(result, Err(AccountError::Changed)), "{result:?}");
}

fn count(connection: &mut Connection, sql: &'static str) -> i64 {
    let rows = connection.query(sql, &[]).expect("rows");
    rows.get(0).expect("a row").get(0).expect("a number")
}

fn sessions(connection: &mut Connection) -> i64 {
    count(connection, "SELECT count(*) FROM sessions")
}

const SOMEONE_WAITS: &str = "SELECT count(*) FROM pg_stat_activity
     WHERE datname = current_database() AND wait_event_type = 'Lock'";
const TWO_WAIT: &str = "SELECT greatest(count(*) - 1, 0) FROM pg_stat_activity
     WHERE datname = current_database() AND wait_event_type = 'Lock'";

#[test]
fn a_name_belongs_to_one_user() {
    in_database!("duydas_a_name", |config| {
        let connection = &mut open(config);
        let ada = account::create(connection, "ada", &stored("one")).expect("a user");
        let taken = account::create(connection, "ada", &stored("two"));
        assert!(matches!(taken, Err(AccountError::NameTaken)), "{taken:?}");
        for name in ["Ada", "", "a b"] {
            let wrong = account::create(connection, name, &stored("one"));
            assert!(matches!(wrong, Err(AccountError::Name(_))), "{wrong:?}");
        }
        let found = account::password_of(connection, "ada").expect("read");
        assert_eq!(found, Some((ada, stored("one"))));
        for name in ["bora", "Ada", "ada\0"] {
            let found = account::password_of(connection, name).expect("read");
            assert_eq!(found, None);
        }
    });
}

#[test]
fn a_token_is_for_its_session_and_its_purpose() {
    in_database!("duydas_a_token", |config| {
        let connection = &mut open(config);
        let (user, tokens) = ada(connection);
        let again = Token::parse(Kind::Access, &tokens.access.text()).expect("a token");
        assert_eq!(
            account::user_of(connection, &again).expect("held").user,
            user
        );
        refused(account::user_of(connection, &tokens.refresh));
        refused(account::refresh(
            connection,
            &tokens.access,
            &attempt(FIRST),
        ));
        // The secret of one session with the number of another.
        let other = sign_in(connection, user, "one").expect("signed in").tokens;
        let mixed = tokens.access.text()[..9 + 32].to_owned() + &other.access.text()[9 + 32..];
        let mixed = Token::parse(Kind::Access, &mixed).expect("a token");
        refused(account::user_of(connection, &mixed));
        assert_eq!(sessions(connection), 2);
        assert!(account::sign_out(connection, tokens.access.session()).expect("done"));
        assert!(!account::sign_out(connection, tokens.access.session()).expect("done"));
        refused(account::user_of(connection, &tokens.access));
        refused(account::refresh(
            connection,
            &tokens.refresh,
            &attempt(FIRST),
        ));
        holds(connection, &other, user);
    });
}

#[test]
fn a_device_has_a_name() {
    in_database!("duydas_a_device", |config| {
        let connection = &mut open(config);
        let (user, _) = ada(connection);
        let one = &stored("one");
        for name in ["", "a\0", &"x".repeat(65)] {
            let begun = account::sign_in(connection, user, one, None, &Given::none(), name);
            assert!(matches!(begun, Err(AccountError::Device(_))), "{begun:?}");
            let begun = account::change_password(connection, user, one, one, &Given::none(), name);
            assert!(matches!(begun, Err(AccountError::Device(_))), "{begun:?}");
        }
        assert_eq!(sessions(connection), 1);
    });
}

#[test]
fn the_database_has_no_token() {
    in_database!("duydas_a_hash", |config| {
        let connection = &mut open(config);
        let (_, first) = ada(connection);
        let mut look = |all: &[&Tokens]| {
            let rows = connection
                .query("SELECT sessions::text FROM sessions", &[])
                .expect("rows");
            let row: String = rows.get(0).expect("a row").get(0).expect("a text");
            for token in all.iter().flat_map(|t| [&t.access, &t.refresh]) {
                assert!(!row.contains(&token.text()[9 + 32..]));
            }
        };
        look(&[&first]);
        let second = next(&mut open(config), &first, FIRST);
        look(&[&first, &second]);
    });
}

#[test]
fn a_refresh_token_is_used_once() {
    in_database!("duydas_a_reuse", |config| {
        let connection = &mut open(config);
        let (user, first) = ada(connection);
        let second = next(connection, &first, FIRST);
        refused(account::user_of(connection, &first.access));
        holds(connection, &second, user);
        // Whoever comes with the first one and does not know the attempt is someone else.
        reused(connection, &first, SECOND);
        refused(account::user_of(connection, &second.access));
        refused(account::refresh(
            connection,
            &second.refresh,
            &attempt(FIRST),
        ));
    });
}

#[test]
fn an_answer_that_did_not_arrive_costs_no_session() {
    in_database!("duydas_a_lost", |config| {
        let connection = &mut open(config);
        let (user, first) = ada(connection);
        let lost = next(connection, &first, FIRST);
        let arrived = next(connection, &first, FIRST);
        assert_eq!(arrived.access.text(), lost.access.text());
        assert_eq!(arrived.refresh.text(), lost.refresh.text());
        holds(connection, &arrived, user);
        // The first request was only slow, and comes when its answer is in use.
        let late = next(connection, &first, FIRST);
        assert_eq!(late.access.text(), arrived.access.text());
        holds(connection, &arrived, user);
        // Once the next one was used too, nobody has a reason to come with the first.
        let third = next(connection, &arrived, FIRST);
        holds(connection, &third, user);
        reused(connection, &first, FIRST);
    });
}

#[test]
fn all_tokens_are_different() {
    in_database!("duydas_a_differ", |config| {
        let connection = &mut open(config);
        let (user, first) = ada(connection);
        let other = sign_in(connection, user, "one").expect("signed in").tokens;
        let second = next(connection, &first, FIRST);
        let third = next(connection, &second, FIRST);
        let beside = next(connection, &other, FIRST);
        let mut all: Vec<String> = [first, other, second, third, beside]
            .iter()
            .flat_map(|t| [t.access.text(), t.refresh.text()])
            .map(|text| text[9 + 32..].to_owned())
            .collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 10);
    });
}

#[test]
fn tokens_hold_only_so_long() {
    in_database!("duydas_a_time", |config| {
        let connection = &mut open(config);
        let (user, first) = ada(connection);
        let left = "SELECT count(*) FROM sessions
             WHERE access_until - clock_timestamp() BETWEEN '14 minutes' AND '15 minutes'
                 AND refresh_until - clock_timestamp() BETWEEN '29 days 23 hours' AND '30 days'";
        assert_eq!(count(connection, left), 1);
        connection
            .batch(
                "UPDATE sessions SET access_until = now() - interval '1 second',
                     refresh_until = now() + interval '1 hour'",
            )
            .expect("later");
        refused(account::user_of(connection, &first.access));
        // The session goes on without an access token that holds.
        let session = first.access.session();
        assert!(account::is_open(connection, session).expect("read"));
        let second = next(connection, &first, FIRST);
        holds(connection, &second, user);
        assert_eq!(count(connection, left), 1);
        let holds_for = |connection: &mut Connection| {
            let access = account::user_of(connection, &second.access);
            access.expect("held").holds_for.as_secs()
        };
        assert!((14 * 60..15 * 60).contains(&holds_for(connection)));
        connection
            .batch("UPDATE sessions SET access_until = now() + interval '1 minute'")
            .expect("sooner");
        assert!((30..60).contains(&holds_for(connection)));
        // Asking again does not make them hold longer.
        connection
            .batch(
                "UPDATE sessions SET access_until = now() - interval '1 second',
                     refresh_until = now() + interval '1 hour'",
            )
            .expect("later");
        next(connection, &first, FIRST);
        refused(account::user_of(connection, &second.access));
        let soon = "SELECT count(*) FROM sessions WHERE refresh_until <= now() + interval '1 hour'";
        assert_eq!(count(connection, soon), 1);
        connection
            .batch("UPDATE sessions SET refresh_until = now() - interval '1 second'")
            .expect("later");
        assert!(!account::is_open(connection, session).expect("read"));
        refused(account::refresh(
            connection,
            &second.refresh,
            &attempt(FIRST),
        ));
        assert_eq!(sessions(connection), 0);
    });
}

#[test]
fn a_new_password_ends_all_sessions_and_begins_one() {
    in_database!("duydas_a_change", |config| {
        let connection = &mut open(config);
        let (user, here) = ada(connection);
        let there = sign_in(connection, user, "one").expect("signed in").tokens;
        let bora = account::create(connection, "bora", &stored("one")).expect("a user");
        let other = sign_in(connection, bora, "one").expect("signed in").tokens;
        changed(change(connection, user, "wrong"));
        assert_eq!(sessions(connection), 3);
        let begun = change(connection, user, "one").expect("changed");
        assert_eq!(begun.ended.len(), 2);
        for tokens in [&here, &there] {
            assert!(begun.ended.contains(&tokens.access.session()));
            refused(account::user_of(connection, &tokens.access));
        }
        holds(connection, &begun.tokens, user);
        holds(connection, &other, bora);
        // What was checked against the old one comes too late.
        changed(sign_in(connection, user, "one"));
        let found = account::password_of(connection, "ada").expect("read");
        assert_eq!(found, Some((user, stored("two"))));
    });
}

/// Two sign in at once after the cost was raised. The second one checked the text that the first
/// one replaced, and has to be able to tell that from a wrong password.
#[test]
fn a_password_is_renewed_with_the_sign_in() {
    in_database!("duydas_a_renew", |config| {
        let connection = &mut open(config);
        let (user, here) = ada(connection);
        let new = &stored("one, dearer");
        let begun = account::sign_in(
            connection,
            user,
            &stored("one"),
            Some(new),
            &Given::none(),
            "tablet",
        );
        assert!(begun.expect("signed in").ended.is_empty());
        holds(connection, &here, user);
        changed(account::sign_in(
            connection,
            user,
            &stored("one"),
            Some(new),
            &Given::none(),
            "tablet",
        ));
        let found = account::password_of(connection, "ada").expect("read");
        assert_eq!(found, Some((user, stored("one, dearer"))));
        sign_in(connection, user, "one, dearer").expect("signed in");
    });
}

#[test]
fn a_user_has_only_so_many_sessions() {
    in_database!("duydas_a_most", |config| {
        let connection = &mut open(config);
        let (user, first) = ada(connection);
        let bora = account::create(connection, "bora", &stored("one")).expect("a user");
        let other = sign_in(connection, bora, "one").expect("signed in").tokens;
        let second = sign_in(connection, user, "one").expect("signed in").tokens;
        for _ in 2..MOST_SESSIONS {
            let begun = sign_in(connection, user, "one").expect("signed in");
            assert!(begun.ended.is_empty());
        }
        // The first one was used since, so the second one is the oldest.
        let first = next(connection, &first, FIRST);
        let begun = sign_in(connection, user, "one").expect("signed in");
        assert_eq!(begun.ended, [second.access.session()]);
        assert_eq!(sessions(connection), MOST_SESSIONS + 1);
        holds(connection, &first, user);
        holds(connection, &other, bora);
        // Those that ran out go first, however many there are.
        connection
            .batch("UPDATE sessions SET refresh_until = now() - interval '1 second'")
            .expect("later");
        let begun = sign_in(connection, user, "one").expect("signed in");
        assert_eq!(begun.ended.len() as i64, MOST_SESSIONS);
    });
}

/// Those that nobody can use any more go, and one that someone is busy with is not waited for.
#[test]
fn sessions_that_ran_out_are_cleared() {
    in_database!("duydas_a_clear", |config| {
        let connection = &mut open(config);
        let (user, _) = ada(connection);
        for _ in 0..2 {
            sign_in(connection, user, "one").expect("signed in");
        }
        assert_eq!(account::clear_sessions(connection).expect("none"), 0);
        connection
            .batch(
                "UPDATE sessions SET refresh_until = now() - interval '1 second'
                 WHERE id IN (SELECT id FROM sessions ORDER BY id LIMIT 2)",
            )
            .expect("later");
        let busy = &mut open(config);
        let mut transaction = busy.begin(Isolation::ReadCommitted).expect("begun");
        let sql = "SELECT id FROM sessions ORDER BY id LIMIT 1 FOR UPDATE";
        transaction.query(sql, &[]).expect("locked");
        assert_eq!(account::clear_sessions(connection).expect("one"), 1);
        transaction.commit().expect("let go");
        assert_eq!(account::clear_sessions(connection).expect("one"), 1);
        assert_eq!(sessions(connection), 1);
    });
}

/// The session that was not refreshed for longest is being refreshed when one too many begins.
#[test]
fn a_session_that_is_being_refreshed_is_not_the_oldest() {
    in_database!("duydas_a_oldest", |config| {
        let connection = &mut open(config);
        let (user, first) = ada(connection);
        let second = sign_in(connection, user, "one").expect("signed in").tokens;
        for _ in 2..MOST_SESSIONS {
            sign_in(connection, user, "one").expect("signed in");
        }
        let mut refresh = connection.begin(Isolation::ReadCommitted).expect("begun");
        refresh
            .batch(
                "UPDATE sessions SET refresh_until = refresh_until + interval '1 hour'
                 WHERE refresh_until = (SELECT min(refresh_until) FROM sessions)",
            )
            .expect("refreshed");
        thread::scope(|scope| {
            let late = scope.spawn(move || sign_in(&mut open(config), user, "one"));
            waiting(config, SOMEONE_WAITS);
            refresh.commit().expect("done");
            let begun = late.join().expect("no panic").expect("signed in");
            assert_eq!(begun.ended, [second.access.session()]);
        });
        holds(connection, &first, user);
    });
}

/// Someone who has the old password signs in while it is being changed.
#[test]
fn no_session_slips_through_a_change_of_the_password() {
    in_database!("duydas_a_slip", |config| {
        let connection = &mut open(config);
        let (user, _) = ada(connection);
        let mut first = connection.begin(Isolation::ReadCommitted).expect("begun");
        first
            .batch("UPDATE users SET password = 'x'")
            .expect("changed");
        thread::scope(|scope| {
            let late = scope.spawn(move || sign_in(&mut open(config), user, "one"));
            waiting(config, SOMEONE_WAITS);
            first.commit().expect("done");
            changed(late.join().expect("no panic"));
        });
        // And the other way around: the change waits, and then ends the new session.
        let mut signing = connection.begin(Isolation::ReadCommitted).expect("begun");
        signing
            .batch(
                "SELECT id FROM users FOR NO KEY UPDATE;
                 INSERT INTO sessions SELECT gen_random_uuid(), user_id, 'x', now(), access_hash,
                     access_until, refresh_hash, refresh_until FROM sessions",
            )
            .expect("signed in");
        thread::scope(|scope| {
            let late = scope.spawn(move || change(&mut open(config), user, "x"));
            waiting(config, SOMEONE_WAITS);
            signing.commit().expect("done");
            let begun = late.join().expect("no panic").expect("changed");
            assert_eq!(begun.ended.len(), 2);
        });
        assert_eq!(sessions(connection), 1);
    });
}

/// A sign-in that comes after a change of the password waits behind it, even if the change itself
/// still waits. If it did not, sign-ins that overlap could keep the change out for ever.
#[test]
fn a_sign_in_does_not_overtake_a_change_of_the_password() {
    in_database!("duydas_a_queue", |config| {
        let connection = &mut open(config);
        let (user, _) = ada(connection);
        let mut before = connection.begin(Isolation::ReadCommitted).expect("begun");
        before
            .batch("SELECT id FROM users FOR SHARE")
            .expect("locked");
        thread::scope(|scope| {
            let first = scope.spawn(move || change(&mut open(config), user, "one"));
            waiting(config, SOMEONE_WAITS);
            let late = scope.spawn(move || sign_in(&mut open(config), user, "one"));
            waiting(config, TWO_WAIT);
            before.commit().expect("done");
            let begun = first.join().expect("no panic").expect("changed");
            assert_eq!(begun.ended.len(), 1);
            changed(late.join().expect("no panic"));
        });
    });
}

/// While an old token waits, the session goes on without it. It has to see that.
#[test]
fn an_old_token_that_waited_is_still_an_old_one() {
    in_database!("duydas_a_waited", |config| {
        let connection = &mut open(config);
        let (_, first) = ada(connection);
        let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
        other
            .batch("UPDATE sessions SET refresh_hash = sha256('next')")
            .expect("changed");
        thread::scope(|scope| {
            let late = scope.spawn(|| reused(&mut open(config), &first, FIRST));
            waiting(config, SOMEONE_WAITS);
            other.commit().expect("done");
            late.join().expect("no panic");
        });
    });
}

/// Someone who has the password signs in without a pause, and it still can be changed.
#[test]
fn signing_in_all_the_time_does_not_keep_the_change_out() {
    in_database!("duydas_a_flood", |config| {
        let connection = &mut open(config);
        let (user, _) = ada(connection);
        thread::scope(|scope| {
            let floods: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(move || {
                        let connection = &mut open(config);
                        let start = Instant::now();
                        while start.elapsed() < PATIENCE {
                            match sign_in(connection, user, "one") {
                                Ok(_) => {}
                                Err(AccountError::Changed) => return true,
                                Err(error) => panic!("{error}"),
                            }
                        }
                        false
                    })
                })
                .collect();
            let watcher = &mut open(config);
            while sessions(watcher) < 30 && !floods.iter().any(|f| f.is_finished()) {
                thread::sleep(Duration::from_millis(5));
            }
            let begun = change(connection, user, "one").expect("changed");
            assert!(begun.ended.len() >= 30);
            for flood in floods {
                assert!(flood.join().expect("no panic"), "never refused");
            }
        });
        assert_eq!(sessions(connection), 1);
    });
}

#[test]
fn asking_at_the_same_time_gives_the_same_tokens() {
    in_database!("duydas_a_race", |config| {
        let connection = &mut open(config);
        let (user, first) = ada(connection);
        let first = &first;
        let all: Vec<Tokens> = thread::scope(|scope| {
            let threads: Vec<_> = (0..6)
                .map(|_| scope.spawn(move || next(&mut open(config), first, FIRST)))
                .collect();
            let all = threads.into_iter().map(|t| t.join().expect("no panic"));
            all.collect()
        });
        for tokens in &all {
            holds(connection, tokens, user);
        }
    });
}

#[test]
fn only_a_whole_token_is_one() {
    let session = "0123456789abcdef0123456789abcdef";
    let secret = "f0".repeat(32);
    let text = format!("duydas_r_{session}{secret}");
    let token = Token::parse(Kind::Refresh, &text).expect("a token");
    assert_eq!(token.text(), text);
    assert_eq!(format!("{:?}", token.session()), "SessionId(..)");
    assert_eq!(format!("{token:?}"), "Token(Refresh, ..)");
    assert_eq!(format!("{:?}", attempt(1)), "Attempt(..)");
    for wrong in [
        "",
        "duydas_r_",
        &text[..text.len() - 1],
        &text[1..],
        &format!("{text}0"),
        &format!(" {text}"),
        &text.to_uppercase(),
        &text.replace("f0", "F0"),
        &text.replace("f0", "g0"),
        &text.replace("f0f0", "ı0"),
        &text.replace("_r_", "_a_"),
    ] {
        assert!(Token::parse(Kind::Refresh, wrong).is_none(), "{wrong}");
    }
}
