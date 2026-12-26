//! Invites against a real PostgreSQL (ADR 0085), as in `store.rs`.

mod common;

use std::thread;

use common::{in_database, open};
use duydas_postgres::Connection;
use duydas_server::account::{self, AccountError, Begun};
use duydas_server::invite::{self, Code, InviteError, MOST_DAYS, MOST_USES};
use duydas_server::password::Stored;
use duydas_server::store;

fn sign_up(connection: &mut Connection, name: &str, code: &Code) -> Result<Begun, AccountError> {
    let password = Stored::new("one".to_owned());
    account::sign_up(connection, name, &password, "telefon", Some(code))
}

fn refused(result: Result<Begun, AccountError>) {
    assert!(matches!(result, Err(AccountError::Invite)), "{result:?}");
}

fn there_is(connection: &mut Connection, name: &str) -> bool {
    account::user_named(connection, name)
        .expect("read")
        .is_some()
}

#[test]
fn an_invite_is_good_for_so_many_accounts_and_its_channels() {
    in_database!("duydas_i_uses", |config| {
        let connection = &mut open(config);
        let ada = account::create(connection, "ada", &Stored::new("one".to_owned())).expect("ada");
        let mut channel = |name| store::create_channel(connection, ada, name).expect("a channel");
        let channels = [channel("Genel"), channel("Haberler"), channel("Gizli")];

        let twice = [channels[1], channels[0], channels[1]];
        let code = invite::create(connection, 2, 7, &twice).expect("an invite");
        let [there] = &invite::list(connection).expect("read")[..] else {
            panic!("one invite");
        };
        assert_eq!((there.uses_left, &there.channels[..]), (2, &channels[..2]));
        assert!(invite::holds(connection, &code).expect("read"));
        let sql =
            "SELECT round(extract(epoch FROM until - created_at) / 86400)::integer FROM invites";
        let days = connection.query_optional(sql, &[], |row| row.get::<i32>(0));
        assert_eq!(days.expect("read"), Some(7));

        // A name that is taken does not cost the invite anything.
        let taken = sign_up(connection, "ada", &code);
        assert!(matches!(taken, Err(AccountError::NameTaken)), "{taken:?}");
        for name in ["bob", "cem"] {
            sign_up(connection, name, &code).expect("a user");
            let user = account::user_named(connection, name).expect("read");
            let user = user.expect("the user");
            let theirs = store::channels(connection, user).expect("read");
            let theirs: Vec<i64> = theirs.iter().map(|(channel, _)| *channel).collect();
            assert_eq!(theirs, channels[..2], "{name}");
        }
        refused(sign_up(connection, "derya", &code));
        // Nor is anyone who has no invite told that a name is taken.
        refused(sign_up(connection, "ada", &code));
        assert!(!there_is(connection, "derya"));
        assert!(!invite::holds(connection, &code).expect("read"));
        assert_eq!(invite::list(connection).expect("read"), []);
        assert_eq!(invite::clear(connection).expect("cleared"), 1);
    });
}

#[test]
fn an_invite_ends() {
    in_database!("duydas_i_ends", |config| {
        let connection = &mut open(config);
        let late = invite::create(connection, 5, 1, &[]).expect("an invite");
        let sql = "UPDATE invites SET until = clock_timestamp()";
        connection.execute(sql, &[]).expect("late");
        let back = invite::create(connection, 5, 1, &[]).expect("an invite");
        let good = invite::create(connection, 5, 1, &[]).expect("an invite");
        let there = invite::list(connection).expect("read");
        assert_eq!(there.len(), 2);
        assert!(invite::remove(connection, there[0].id).expect("removed"));
        assert!(!invite::remove(connection, there[0].id).expect("nothing"));
        for code in [late, back] {
            assert!(!invite::holds(connection, &code).expect("read"));
            refused(sign_up(connection, "ada", &code));
        }
        assert_eq!(
            invite::clear(connection).expect("cleared"),
            1,
            "the late one"
        );
        sign_up(connection, "ada", &good).expect("a user");
    });
}

#[test]
fn an_invite_has_limits_and_the_database_not_its_code() {
    in_database!("duydas_i_limits", |config| {
        let connection = &mut open(config);
        for uses in [i32::MIN, 0, MOST_USES + 1] {
            let wrong = invite::create(connection, uses, 1, &[]);
            assert!(matches!(wrong, Err(InviteError::Uses)), "{wrong:?}");
        }
        for days in [-1, 0, MOST_DAYS + 1] {
            let wrong = invite::create(connection, 1, days, &[]);
            assert!(matches!(wrong, Err(InviteError::Days)), "{wrong:?}");
        }
        let wrong = invite::create(connection, 1, 1, &[7]);
        assert!(matches!(wrong, Err(InviteError::NoChannel(7))), "{wrong:?}");
        assert_eq!(
            invite::list(connection).expect("read"),
            [],
            "all or nothing"
        );

        let codes = [(1, 1), (MOST_USES, MOST_DAYS)]
            .map(|(uses, days)| invite::create(connection, uses, days, &[]).expect("an invite"));
        assert_ne!(codes[0].text(), codes[1].text());
        let sql = "SELECT string_agg(invites::text, ' ') FROM invites";
        let all = connection.query_optional(sql, &[], |row| row.get::<String>(0));
        let all = all.expect("read").expect("rows");
        for code in codes {
            let digits = code.text().split_off("duydas_i_".len());
            assert!(!all.contains(&digits), "the code is there");
        }
    });
}

/// All at once, and only one of them can have it.
#[test]
fn the_last_use_is_for_one() {
    in_database!("duydas_i_race", |config| {
        let code = invite::create(&mut open(config), 1, 1, &[]).expect("an invite");
        let code = &code;
        let made: usize = thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|n| {
                    scope.spawn(move || {
                        let connection = &mut open(config);
                        match sign_up(connection, &format!("user{n}"), code) {
                            Ok(_) => 1,
                            Err(AccountError::Invite) => 0,
                            Err(error) => panic!("{error}"),
                        }
                    })
                })
                .collect();
            let made = threads.into_iter().map(|t| t.join().expect("a thread"));
            made.sum()
        });
        assert_eq!(made, 1);
        let users = account::user_names(&mut open(config)).expect("read");
        assert_eq!(users.len(), 1);
    });
}
