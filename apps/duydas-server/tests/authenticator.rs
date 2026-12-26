//! Codes for the second step of signing in (ADR 0094).

use std::thread;

use duydas_postgres::{Connection, Isolation};
use duydas_server::account::{self, AccountError, Begun};
use duydas_server::authenticator::{self, Given, Private, RECOVERY_CODES, Refusal};
use duydas_server::password::Stored;
use duydas_server::{ban, manage};

mod common;
use common::codes::code;
use common::{in_database, open, waiting};

const FOUR_LOCKED: &str = "SELECT count(*) - 3 FROM pg_stat_activity
     WHERE wait_event_type = 'Lock' AND datname = current_database()";
const ONE_LOCKED: &str = "SELECT count(*) FROM pg_stat_activity
     WHERE wait_event_type = 'Lock' AND datname = current_database()";
const TWO_LOCKED: &str = "SELECT count(*) - 1 FROM pg_stat_activity
     WHERE wait_event_type = 'Lock' AND datname = current_database()";

fn password() -> Stored {
    Stored::new("one".to_owned())
}

fn given(code: &str) -> Given {
    Given::new(code.to_owned())
}

fn sign_in(connection: &mut Connection, user: i64, code: &str) -> Result<Begun, AccountError> {
    account::sign_in(connection, user, &password(), None, &given(code), "telefon")
}

fn begin(connection: &mut Connection, user: i64) -> Private {
    authenticator::begin(connection, user, &password()).expect("a secret")
}

/// A user who needs a code, their secret and their recovery codes. The code of this step is used.
fn with_app(connection: &mut Connection, name: &str) -> (i64, String, Vec<String>) {
    let user = account::create(connection, name, &password()).expect("a user");
    let secret = begin(connection, user).text().to_owned();
    let now = code(connection, &secret, 0);
    let codes = authenticator::turn_on(connection, user, &given(&now)).expect("on");
    let codes = codes.iter().map(|code| code.text().to_owned()).collect();
    (user, secret, codes)
}

/// As if the last code had been taken long ago.
fn wait_for_the_next(connection: &mut Connection) {
    let sql = "UPDATE authenticators SET last_step = 0";
    connection.batch(sql).expect("set back");
}

fn refused<T>(done: Result<T, AccountError>) -> Refusal {
    match done.map(drop) {
        Err(AccountError::Code(refusal)) => refusal,
        other => panic!("{other:?}"),
    }
}

/// One that is wrong now and in the steps around it.
fn wrong(connection: &mut Connection, secret: &str) -> String {
    let right = [-2, -1, 0, 1, 2].map(|steps| code(connection, secret, steps));
    let mut all = (0..10).map(|number| format!("{number:06}"));
    all.find(|code| !right.contains(code)).expect("a wrong one")
}

const SESSIONS: &str = "SELECT count(*) FROM sessions";
const CODES: &str = "SELECT count(*) FROM recovery_codes";

fn count(connection: &mut Connection, sql: &'static str) -> i64 {
    let count = connection.query_optional(sql, &[], |row| row.get(0));
    count.expect("read").expect("a number")
}

#[test]
fn nobody_needs_a_code_before_they_have_shown_one() {
    in_database!("duydas_c_begin", |config| {
        let connection = &mut open(config);
        let user = account::create(connection, "ada", &password()).expect("a user");
        let is_on = |connection: &mut Connection| {
            let is_on = authenticator::is_on(connection, user).expect("read");
            let me = manage::me(connection, user).expect("read");
            assert_eq!(me.has_authenticator, is_on);
            is_on
        };
        // Whoever has no app may send something nevertheless.
        sign_in(connection, user, "123456").expect("signed in");
        let none = authenticator::turn_on(connection, user, &given("123456"));
        assert!(matches!(none, Err(AccountError::Refused)), "{none:?}");
        let other = Stored::new("two".to_owned());
        let no = authenticator::begin(connection, user, &other);
        assert!(matches!(no, Err(AccountError::Changed)), "{no:?}");

        let first = begin(connection, user);
        let second = begin(connection, user);
        assert_ne!(first.text(), second.text());
        sign_in(connection, user, "").expect("signed in");
        let old = code(connection, first.text(), 0);
        let no = authenticator::turn_on(connection, user, &given(&old));
        assert_eq!(refused(no), Refusal::Wrong);
        assert!(!is_on(connection));

        let now = code(connection, second.text(), 0);
        let codes = authenticator::turn_on(connection, user, &given(&now)).expect("on");
        assert_eq!(codes.len(), RECOVERY_CODES);
        assert!(is_on(connection));
        // That one is used up.
        assert_eq!(refused(sign_in(connection, user, &now)), Refusal::Wrong);
        let again = authenticator::turn_on(connection, user, &given(&now));
        assert!(matches!(again, Err(AccountError::Refused)), "{again:?}");
        let another = authenticator::begin(connection, user, &password());
        assert!(
            matches!(another, Err(AccountError::HasAuthenticator)),
            "{another:?}"
        );
        assert!(is_on(connection));
    });
}

#[test]
fn whoever_has_an_app_needs_its_codes() {
    in_database!("duydas_c_codes", |config| {
        let connection = &mut open(config);
        let (user, secret, _) = with_app(connection, "ada");
        let bob = account::create(connection, "bob", &password()).expect("a user");
        sign_in(connection, bob, "").expect("without one");
        assert_eq!(refused(sign_in(connection, user, "")), Refusal::Needed);
        let sessions = count(connection, SESSIONS);
        for steps in [-1, 0, 1] {
            wait_for_the_next(connection);
            let code = code(connection, &secret, steps);
            sign_in(connection, user, &code).expect("signed in");
            assert_eq!(refused(sign_in(connection, user, &code)), Refusal::Wrong);
        }
        // None from before the last one, although it would have held by itself.
        let earlier = code(connection, &secret, -1);
        assert_eq!(refused(sign_in(connection, user, &earlier)), Refusal::Wrong);
        wait_for_the_next(connection);
        for steps in [-3, 3] {
            let code = code(connection, &secret, steps);
            assert_eq!(refused(sign_in(connection, user, &code)), Refusal::Wrong);
        }
        assert_eq!(count(connection, SESSIONS), sessions + 3);

        // A new password takes one too, and nothing is changed without it.
        let new = Stored::new("two".to_owned());
        let change = |connection: &mut Connection, code: &str| {
            account::change_password(connection, user, &password(), &new, &given(code), "telefon")
        };
        assert_eq!(refused(change(connection, "")), Refusal::Needed);
        let wrong = wrong(connection, &secret);
        assert_eq!(refused(change(connection, &wrong)), Refusal::Wrong);
        assert_eq!(count(connection, SESSIONS), sessions + 3);
        let now = code(connection, &secret, 0);
        sign_in(connection, user, &now).expect("still the old password");
        wait_for_the_next(connection);
        change(connection, &now).expect("changed");
        let old = sign_in(connection, user, "");
        assert!(matches!(old, Err(AccountError::Changed)), "{old:?}");
        assert!(authenticator::is_on(connection, user).expect("read"));
    });
}

/// Whoever knew the old one may have asked for that secret.
#[test]
fn a_new_password_takes_away_a_secret_that_was_not_shown() {
    in_database!("duydas_c_unshown", |config| {
        let connection = &mut open(config);
        let user = account::create(connection, "ada", &password()).expect("a user");
        let is_gone = |connection: &mut Connection, secret: &Private| {
            let now = code(connection, secret.text(), 0);
            let on = authenticator::turn_on(connection, user, &given(&now));
            assert!(matches!(on, Err(AccountError::Refused)), "{on:?}");
        };
        let secret = begin(connection, user);
        account::change_password(
            connection,
            user,
            &password(),
            &password(),
            &Given::none(),
            "telefon",
        )
        .expect("changed");
        is_gone(connection, &secret);
        let secret = begin(connection, user);
        account::set_password(connection, user, &password()).expect("set");
        is_gone(connection, &secret);
        // One that is on stays.
        let (user, _, _) = with_app(connection, "bob");
        account::set_password(connection, user, &password()).expect("set");
        assert!(authenticator::is_on(connection, user).expect("read"));
    });
}

#[test]
fn a_recovery_code_is_good_once() {
    in_database!("duydas_c_recovery", |config| {
        let connection = &mut open(config);
        let (user, secret, codes) = with_app(connection, "ada");
        let (_, _, others) = with_app(connection, "bob");
        let first = codes[0].to_uppercase().replace('-', " ");
        sign_in(connection, user, &first).expect("signed in");
        assert_eq!(
            refused(sign_in(connection, user, &codes[0])),
            Refusal::Wrong
        );
        assert_eq!(
            refused(sign_in(connection, user, &others[0])),
            Refusal::Wrong
        );
        for code in &codes[1..] {
            sign_in(connection, user, code).expect("signed in");
        }
        // The app still works, and the database knows none of the codes.
        wait_for_the_next(connection);
        let now = code(connection, &secret, 0);
        sign_in(connection, user, &now).expect("signed in");
        assert_eq!(count(connection, CODES), 10);
        let sql = "SELECT count(*) FROM recovery_codes WHERE length(hash) = 32";
        let hashes = connection.query_optional(sql, &[], |row| row.get(0));
        assert_eq!(hashes.expect("read"), Some(10_i64));
    });
}

#[test]
fn whoever_guesses_has_to_wait_and_then_to_stop() {
    in_database!("duydas_c_guesses", |config| {
        let connection = &mut open(config);
        let (user, secret, codes) = with_app(connection, "ada");
        let wrong = wrong(connection, &secret);
        let right = |connection: &mut Connection| {
            wait_for_the_next(connection);
            let code = code(connection, &secret, 0);
            sign_in(connection, user, &code)
        };
        for _ in 0..9 {
            assert_eq!(refused(sign_in(connection, user, &wrong)), Refusal::Wrong);
        }
        // What counts is how many there are in a row.
        right(connection).expect("signed in");
        for _ in 0..10 {
            assert_eq!(refused(sign_in(connection, user, &wrong)), Refusal::Wrong);
        }
        assert_eq!(refused(right(connection)), Refusal::Paused);
        assert_eq!(refused(sign_in(connection, user, "")), Refusal::Needed);
        let earlier = |minutes: i32| {
            let sql =
                "UPDATE authenticators SET wrong_at = wrong_at - $1::integer * interval '1 minute'";
            open(config).execute(sql, &[minutes.into()]).expect("set");
        };
        earlier(14);
        assert_eq!(refused(right(connection)), Refusal::Paused);
        earlier(1);
        assert_eq!(refused(sign_in(connection, user, &wrong)), Refusal::Wrong);
        assert_eq!(refused(right(connection)), Refusal::Paused);
        earlier(15);
        right(connection).expect("signed in");

        let sql = "UPDATE authenticators SET wrong = 99";
        connection.batch(sql).expect("set");
        assert_eq!(refused(sign_in(connection, user, &wrong)), Refusal::Wrong);
        earlier(100_000);
        assert_eq!(refused(right(connection)), Refusal::Paused);
        sign_in(connection, user, &codes[0]).expect("signed in");
        right(connection).expect("the app is good again");
        // Nobody guesses a recovery code, so a wrong one neither counts nor stops.
        for wrong in ["aaaa", "aaaa-aaaa-aaaa-aaaa"].repeat(6) {
            assert_eq!(refused(sign_in(connection, user, wrong)), Refusal::Wrong);
        }
        right(connection).expect("signed in");
    });
}

#[test]
fn an_app_can_be_given_up() {
    in_database!("duydas_c_off", |config| {
        let connection = &mut open(config);
        let (user, secret, codes) = with_app(connection, "ada");
        let off = |connection: &mut Connection, password: &Stored, code: &str| {
            authenticator::turn_off(connection, user, password, &given(code))
        };
        let other = Stored::new("two".to_owned());
        let no = off(connection, &other, &codes[0]);
        assert!(matches!(no, Err(AccountError::Changed)), "{no:?}");
        assert_eq!(refused(off(connection, &password(), "")), Refusal::Needed);
        let wrong = wrong(connection, &secret);
        assert_eq!(
            refused(off(connection, &password(), &wrong)),
            Refusal::Wrong
        );
        assert!(authenticator::is_on(connection, user).expect("read"));
        off(connection, &password(), &codes[0]).expect("off");
        sign_in(connection, user, "").expect("without a code");
        assert_eq!(count(connection, CODES), 0);
        off(connection, &password(), "").expect("off already");

        // The operator needs neither.
        let (user, _, _) = with_app(connection, "bob");
        assert!(authenticator::drop_for(connection, user).expect("dropped"));
        assert!(!authenticator::drop_for(connection, user).expect("already"));
        sign_in(connection, user, "").expect("without a code");
        // One that was not on yet is no change for the user.
        begin(connection, user);
        assert!(!authenticator::drop_for(connection, user).expect("dropped"));
    });
}

/// Whoever is banned hears that, and not that a code is needed, and a new password that the
/// operator gives does not let someone in who only has that.
#[test]
fn the_other_reasons_still_hold() {
    in_database!("duydas_c_others", |config| {
        let connection = &mut open(config);
        let (user, _, codes) = with_app(connection, "ada");
        account::set_password(connection, user, &password()).expect("set");
        assert_eq!(refused(sign_in(connection, user, "")), Refusal::Needed);
        assert!(ban::ban(connection, user).expect("banned"));
        let no = sign_in(connection, user, &codes[0]);
        assert!(matches!(no, Err(AccountError::Banned)), "{no:?}");
        let no = authenticator::turn_off(connection, user, &password(), &given(&codes[0]));
        assert!(matches!(no, Err(AccountError::Changed)), "{no:?}");
        assert!(ban::let_back(connection, user).expect("back"));
        // It was not used up.
        sign_in(connection, user, &codes[0]).expect("signed in");
    });
}

#[test]
fn two_do_not_get_in_with_the_same_code() {
    in_database!("duydas_c_race", |config| {
        let connection = &mut open(config);
        let (user, secret, codes) = with_app(connection, "ada");
        for is_recovery in [false, true] {
            wait_for_the_next(connection);
            let code = if is_recovery {
                codes[0].clone()
            } else {
                code(connection, &secret, 0)
            };
            // All of them wait for the user's row at first.
            let held = &mut open(config);
            let mut held = held.begin(Isolation::ReadCommitted).expect("begun");
            let lock = "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE";
            held.query(lock, &[user.into()]).expect("locked");
            let in_with_it = thread::scope(|scope| {
                let all: Vec<_> = (0..4)
                    .map(|_| scope.spawn(|| sign_in(&mut open(config), user, &code).is_ok()))
                    .collect();
                waiting(config, FOUR_LOCKED);
                held.commit().expect("over");
                let all = all.into_iter().map(|one| one.join().expect("no panic"));
                all.filter(|is_in| *is_in).count()
            });
            assert_eq!(in_with_it, 1);
        }
    });
}

/// Whoever is signed in, but does not have the app, may not even know the password.
#[test]
fn a_secret_that_someone_guesses_at_is_gone() {
    in_database!("duydas_c_pending", |config| {
        let connection = &mut open(config);
        let user = account::create(connection, "ada", &password()).expect("a user");
        let confirm = |connection: &mut Connection, code: &str| {
            authenticator::turn_on(connection, user, &given(code)).map(drop)
        };
        begin(connection, user);
        let secret = begin(connection, user).text().to_owned();
        let bad = wrong(connection, &secret);
        for _ in 0..9 {
            assert_eq!(refused(confirm(connection, &bad)), Refusal::Wrong);
        }
        // Whoever begins anew has all tries again.
        let secret = begin(connection, user).text().to_owned();
        let bad = wrong(connection, &secret);
        for _ in 0..10 {
            assert_eq!(refused(confirm(connection, &bad)), Refusal::Wrong);
        }
        let now = code(connection, &secret, 0);
        let gone = confirm(connection, &now);
        assert!(matches!(gone, Err(AccountError::Refused)), "{gone:?}");
        assert!(matches!(sign_in(connection, user, ""), Ok(Begun { .. })));

        // Those that were wrong before it was on do not count after.
        let secret = begin(connection, user).text().to_owned();
        let bad = wrong(connection, &secret);
        for _ in 0..9 {
            refused(confirm(connection, &bad));
        }
        let now = code(connection, &secret, 0);
        confirm(connection, &now).expect("on");
        assert_eq!(
            count(connection, "SELECT wrong::bigint FROM authenticators"),
            0
        );

        // Someone who was banned meanwhile gets no codes.
        let bora = account::create(connection, "bora", &password()).expect("a user");
        let secret = begin(connection, bora).text().to_owned();
        ban::ban(connection, bora).expect("banned");
        let now = code(connection, &secret, 0);
        let not = authenticator::turn_on(connection, bora, &given(&now)).map(drop);
        assert!(matches!(not, Err(AccountError::Refused)), "{not:?}");
    });
}

/// While someone turns it on, nobody turns it off without a code, and neither waits for the other
/// for ever.
#[test]
fn whoever_turns_it_off_waits_for_whoever_turns_it_on() {
    in_database!("duydas_c_onoff", |config| {
        let connection = &mut open(config);
        let user = account::create(connection, "ada", &password()).expect("a user");
        let secret = begin(connection, user).text().to_owned();
        let now = code(connection, &secret, 0);
        let mut other = open(config);
        let mut third = open(config);
        let mut lock = connection.begin(Isolation::ReadCommitted).expect("begun");
        lock.query(
            "SELECT 1 FROM users WHERE id = $1 FOR UPDATE",
            &[user.into()],
        )
        .expect("locked");
        thread::scope(|scope| {
            let on = scope.spawn(|| authenticator::turn_on(&mut other, user, &given(&now)));
            waiting(config, ONE_LOCKED);
            let off = scope
                .spawn(|| authenticator::turn_off(&mut third, user, &password(), &Given::none()));
            waiting(config, TWO_LOCKED);
            lock.commit().expect("let go");
            on.join().expect("no panic").expect("on");
            assert_eq!(refused(off.join().expect("no panic")), Refusal::Needed);
        });
        assert!(authenticator::is_on(connection, user).expect("asked"));
    });
}

#[test]
fn the_operator_waits_for_whoever_uses_a_recovery_code() {
    in_database!("duydas_c_dropwait", |config| {
        let connection = &mut open(config);
        let (user, _, _) = with_app(connection, "ada");
        let mut other = open(config);
        let mut lock = connection.begin(Isolation::ReadCommitted).expect("begun");
        // As far as someone is who signs in with one.
        for sql in [
            "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE",
            "DELETE FROM recovery_codes WHERE user_id = $1",
        ] {
            lock.query(sql, &[user.into()]).expect("done");
        }
        thread::scope(|scope| {
            let drop_it = scope.spawn(|| authenticator::drop_for(&mut other, user));
            waiting(config, ONE_LOCKED);
            let sql = "UPDATE authenticators SET wrong = 0 WHERE user_id = $1";
            lock.execute(sql, &[user.into()]).expect("no deadlock");
            lock.commit().expect("let go");
            assert!(drop_it.join().expect("no panic").expect("dropped"));
        });
    });
}
