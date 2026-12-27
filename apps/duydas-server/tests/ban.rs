//! Removing and banning users, and the record of it, against a real PostgreSQL (ADR 0092), as in
//! `store.rs`.

mod common;

use std::thread;

use common::{NO_COMMIT, in_database, open, waiting};
use duydas_core::permissions::Permissions;
use duydas_postgres::{Connection, Isolation};
use duydas_proto::requests::Act;
use duydas_server::account::{self, AccountError, Attempt};
use duydas_server::authenticator::Given;
use duydas_server::ban;
use duydas_server::invite;
use duydas_server::manage::{self, ManageError, roles, users};
use duydas_server::password::Stored;
use duydas_server::record::{self, KEPT_FOR_DAYS};
use duydas_server::role::{self, RoleError};
use duydas_server::store::{self, StoreError};

const NONE: Permissions = Permissions::empty();
const KICK: Permissions = Permissions::KICK_MEMBERS;
const BAN: Permissions = Permissions::BAN_MEMBERS;
/// How many wait for a lock.
const LOCKED: &str = "SELECT count(*) FROM pg_stat_activity
     WHERE wait_event_type = 'Lock' AND datname = current_database()";

fn password() -> Stored {
    Stored::new("one".to_owned())
}

/// Users, of whom each has a role of their own with these permissions.
fn make<const N: usize>(connection: &mut Connection, all: [(&str, Permissions); N]) -> [i64; N] {
    all.map(|(name, permissions)| {
        let id = account::create(connection, name, &password()).expect("a user");
        role::create(connection, name, permissions).expect("a role");
        role::give(connection, name, id).expect("given");
        id
    })
}

fn sign_in(connection: &mut Connection, user: i64) -> Result<account::Begun, AccountError> {
    account::sign_in(
        connection,
        user,
        &password(),
        None,
        &Given::none(),
        "telefon",
    )
}

fn may(connection: &mut Connection, user: i64) -> Permissions {
    manage::me(connection, user).expect("read").permissions
}

fn remove(connection: &mut Connection, by: i64, user: i64) -> Result<(), ManageError> {
    let mut changed = None;
    let done = users::remove(connection, by, user, &mut changed);
    assert_eq!(changed, done.is_ok().then_some(user));
    done
}

fn ban(connection: &mut Connection, by: i64, user: i64) -> Result<bool, ManageError> {
    let mut changed = None;
    let done = users::ban(connection, by, user, &mut changed);
    assert_eq!(changed, matches!(done, Ok(true)).then_some(user));
    done
}

/// What was done, by whom and to whom, the oldest first.
fn done(connection: &mut Connection) -> Vec<(String, Act, String)> {
    let entries = record::list(connection, i64::MAX, 1000).expect("read");
    let entries = entries.into_iter().rev();
    entries
        .map(|entry| (entry.by.unwrap_or("-".to_owned()), entry.act, entry.name))
        .collect()
}

/// Forgets that, and what the gateway was to look at.
fn forget(connection: &mut Connection) {
    connection
        .batch("DELETE FROM moderation; DELETE FROM changed_users")
        .expect("forgotten");
}

/// Whom the gateway is to look at.
fn noted(connection: &mut Connection) -> Vec<i64> {
    let noted = store::changed_users(connection).expect("read");
    noted.into_iter().map(|(user, _)| user).collect()
}

#[test]
fn whoever_is_removed_has_nothing_left_but_the_account() {
    in_database!("duydas_b_remove", |config| {
        let connection = &mut open(config);
        let [ada, bob, cem] = make(
            connection,
            [
                ("ada", KICK | Permissions::CREATE_INVITES),
                ("bob", Permissions::CREATE_INVITES),
                ("cem", NONE),
            ],
        );
        let channels = ["genel", "oyun"]
            .map(|name| store::create_channel(connection, bob, name).expect("a channel"));
        store::add_member(connection, channels[0], cem).expect("in");
        let (_, code) = manage::create_invite(connection, bob, 5, 5, &channels).expect("made");
        let access = sign_in(connection, bob).expect("signed in").tokens.access;
        assert!(invite::holds(connection, &code).expect("looked"));
        forget(connection);

        remove(connection, ada, bob).expect("removed");
        assert_eq!(store::channels(connection, bob).expect("read"), []);
        let everyone = Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES;
        assert_eq!(may(connection, bob), everyone);
        assert!(!invite::holds(connection, &code).expect("looked"));
        assert_eq!(invite::list(connection).expect("read"), []);
        // Others keep what they have, and the gateway looks at the one who was removed.
        assert_eq!(store::channels(connection, cem).expect("read").len(), 1);
        assert_eq!(noted(connection), [bob]);
        // It is not the end: the session goes on, and someone can take them in again.
        assert_eq!(
            account::user_of(connection, &access).expect("holds").user,
            bob
        );
        sign_in(connection, bob).expect("signed in");
        store::add_member(connection, channels[0], bob).expect("in again");
        role::give(connection, "bob", bob).expect("given");
        let all = done(connection);
        let entry = |by: &str, act| (by.to_owned(), act, "bob".to_owned());
        let again = [entry("-", Act::TOOK_IN), entry("-", Act::GAVE_ROLE)];
        assert_eq!(all[0], entry("ada", Act::REMOVED));
        assert_eq!(all[1..], again);

        // The operator's command does the same.
        assert!(ban::remove(connection, bob).expect("removed"));
        assert_eq!(store::channels(connection, bob).expect("read"), []);
        assert_eq!(done(connection)[3..], [entry("-", Act::REMOVED)]);
        // Once more there is nothing to take, so it is not in the record either.
        assert!(!ban::remove(connection, bob).expect("nothing"));
        assert_eq!(done(connection).len(), 4);
        assert!(!ban::remove(connection, 999).expect("nobody"));
    });
}

#[test]
fn whoever_is_banned_gets_in_no_more() {
    in_database!("duydas_b_ban", |config| {
        let connection = &mut open(config);
        let [ada, bob, cem] = make(
            connection,
            [
                (
                    "ada",
                    BAN | Permissions::MANAGE_ROLES | Permissions::MANAGE_CHANNELS,
                ),
                ("bob", NONE),
                ("cem", NONE),
            ],
        );
        role::set(
            connection,
            "everyone",
            Permissions::SEND_MESSAGES | Permissions::CREATE_INVITES,
        )
        .expect("set");
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::add_member(connection, channel, bob).expect("in");
        let begun = sign_in(connection, bob).expect("signed in").tokens;
        let others = sign_in(connection, cem).expect("signed in").tokens;
        let (_, code) = manage::create_invite(connection, bob, 5, 5, &[]).expect("made");
        forget(connection);

        assert!(ban(connection, ada, bob).expect("banned"));
        assert_eq!(noted(connection), [bob]);
        assert!(!ban(connection, ada, bob).expect("already"));
        assert_eq!(store::channels(connection, bob).expect("read"), []);
        assert!(!invite::holds(connection, &code).expect("looked"));
        // Not even what everyone may.
        assert_eq!(may(connection, bob), NONE);
        let no = manage::create_invite(connection, bob, 1, 1, &[]).map(drop);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        for no in [
            sign_in(connection, bob).map(drop),
            account::user_of(connection, &begun.access).map(drop),
            account::refresh(connection, &begun.refresh, &Attempt::new([1; 16])).map(drop),
            account::change_password(
                connection,
                bob,
                &password(),
                &password(),
                &Given::none(),
                "telefon",
            )
            .map(drop),
        ]
        .iter()
        .zip([
            "the user is banned",
            "the token does not hold",
            "the token does not hold",
            "the password was changed meanwhile",
        ])
        .map(|(no, why)| (no.as_ref().expect_err("banned").to_string(), why))
        {
            assert_eq!(no.0, no.1);
        }
        account::user_of(connection, &others.access).expect("only that one");
        // Someone who does not have the password learns nothing.
        let wrong = Stored::new("two".to_owned());
        let wrong =
            account::sign_in(connection, bob, &wrong, None, &Given::none(), "telefon").map(drop);
        assert!(matches!(wrong, Err(AccountError::Changed)), "{wrong:?}");

        // Nobody gives them anything, the operator neither.
        let mut changed = None;
        let no = manage::add_member(connection, ada, channel, "bob", &mut changed);
        assert!(matches!(no, Err(ManageError::NoUser)), "{no:?}");
        let everyone = roles::list(connection, ada).expect("read");
        let role = everyone
            .iter()
            .find(|role| role.name == "bob")
            .expect("there");
        let no = roles::give(connection, ada, role.id, "bob");
        assert!(matches!(no, Err(ManageError::NoUser)), "{no:?}");
        let no = store::add_member(connection, channel, bob);
        assert!(matches!(no, Err(StoreError::Banned)), "{no:?}");
        let no = store::create_channel(connection, bob, "oyun");
        assert!(matches!(no, Err(StoreError::Banned)), "{no:?}");
        let no = role::give(connection, "bob", bob);
        assert!(matches!(no, Err(RoleError::Banned)), "{no:?}");
        let no = remove(connection, ada, bob);
        assert!(
            matches!(no, Err(ManageError::NoRole)),
            "ada may only ban: {no:?}"
        );
        assert!(!ban::remove(connection, bob).expect("nothing to remove"));

        let (bans, more) = users::bans(connection, ada).expect("read");
        assert!(!more);
        assert_eq!(bans, ban::list(connection).expect("read"));
        let [one] = &bans[..] else {
            panic!("{bans:?}");
        };
        assert_eq!((one.user, &*one.name), (bob, "bob"));
        assert_eq!(one.by.as_deref(), Some("ada"));
        assert!(one.at_ms > 1_700_000_000_000 && one.at.starts_with("20"));

        assert!(users::let_back(connection, ada, bob).expect("back"));
        assert!(!users::let_back(connection, ada, bob).expect("already"));
        sign_in(connection, bob).expect("signed in");
        assert_eq!(store::channels(connection, bob).expect("read"), []);
        assert_eq!(
            users::bans(connection, ada).expect("read"),
            (Vec::new(), false)
        );
        let entry = |by: &str, act| (by.to_owned(), act, "bob".to_owned());
        let twice = [entry("ada", Act::BANNED), entry("ada", Act::LET_BACK)];
        assert_eq!(done(connection), twice);

        assert!(ban::ban(connection, bob).expect("banned"));
        assert!(!ban::ban(connection, bob).expect("already"));
        assert_eq!(ban::list(connection).expect("read")[0].by, None);
        assert!(ban::let_back(connection, bob).expect("back"));
        assert!(!ban::let_back(connection, bob).expect("already"));
        let twice = [entry("-", Act::BANNED), entry("-", Act::LET_BACK)];
        assert_eq!(done(connection)[2..], twice);
    });
}

#[test]
fn one_removes_only_those_whom_one_is_above() {
    in_database!("duydas_b_above", |config| {
        let connection = &mut open(config);
        let root = Permissions::ADMINISTRATOR;
        let [ada, bob, cem, eda, one, two] = make(
            connection,
            [
                ("ada", KICK),
                ("bob", BAN),
                ("cem", KICK),
                ("eda", NONE),
                ("one", root),
                ("two", root),
            ],
        );
        // By what they may, by whom they are, and because there is no such right.
        for (by, user) in [
            (ada, bob),
            (ada, cem),
            (ada, one),
            (ada, ada),
            (bob, eda),
            (eda, eda),
        ] {
            let no = remove(connection, by, user);
            assert!(
                matches!(no, Err(ManageError::NoRole)),
                "{by} {user}: {no:?}"
            );
        }
        for (by, user) in [
            (bob, ada),
            (bob, one),
            (bob, bob),
            (ada, eda),
            (one, two),
            (one, one),
        ] {
            let no = ban(connection, by, user);
            assert!(
                matches!(no, Err(ManageError::NoRole)),
                "{by} {user}: {no:?}"
            );
        }
        // Whoever may not do it does not wait for others, nor hold them up.
        let held = &mut open(config);
        let mut held = held.begin(Isolation::ReadCommitted).expect("begun");
        let lock = "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE";
        held.query(lock, &[cem.into()]).expect("locked");
        let no = remove(connection, ada, cem);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        held.commit().expect("over");
        let no = users::let_back(connection, ada, eda);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        let no = users::bans(connection, ada);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        let no = users::record(connection, bob, i64::MAX, 10);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        for no in [
            remove(connection, ada, 999),
            ban(connection, bob, 999).map(drop),
            users::let_back(connection, bob, 999).map(drop),
        ] {
            assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        }
        remove(connection, ada, eda).expect("removed");
        assert!(ban(connection, bob, eda).expect("banned"));
        let no = remove(connection, one, eda);
        assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        assert!(ban(connection, one, bob).expect("banned"));
        assert!(users::let_back(connection, two, bob).expect("back"));
    });
}

/// Whatever is under way when someone is banned, they have nothing afterwards.
#[test]
fn nothing_slips_past_a_ban() {
    in_database!("duydas_b_race", |config| {
        // With this someone leaves more behind than what others gave them.
        let makes = Permissions::MANAGE_CHANNELS | Permissions::CREATE_INVITES;
        let connection = &mut open(config);
        let [ada, bob] = make(
            connection,
            [("ada", Permissions::ADMINISTRATOR), ("bob", makes)],
        );
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        let role = roles::list(connection, ada).expect("read");
        let role = role
            .iter()
            .find(|role| role.name == "bob")
            .expect("there")
            .id;
        let sign = |database: &mut Connection| match sign_in(database, bob) {
            Ok(_) => true,
            Err(AccountError::Banned) => false,
            Err(error) => panic!("{error:?}"),
        };
        let add = |database: &mut Connection| match manage::add_member(
            database, ada, channel, "bob", &mut None,
        ) {
            Ok(_) => true,
            Err(ManageError::NoUser) => false,
            Err(error) => panic!("{error:?}"),
        };
        let change = |database: &mut Connection| {
            let changed = account::change_password(
                database,
                bob,
                &password(),
                &password(),
                &Given::none(),
                "telefon",
            );
            match changed {
                Ok(_) => true,
                Err(AccountError::Changed) => false,
                Err(error) => panic!("{error:?}"),
            }
        };
        let operator = |database: &mut Connection| match store::add_member(database, channel, bob) {
            Ok(_) => true,
            Err(StoreError::Banned) => false,
            Err(error) => panic!("{error:?}"),
        };
        let give = |database: &mut Connection| match role::give(database, "bob", bob) {
            Ok(_) => true,
            Err(RoleError::Banned) => false,
            Err(error) => panic!("{error:?}"),
        };
        let made = |made: Result<(), ManageError>| match made {
            Ok(()) => true,
            Err(ManageError::NoRole | ManageError::NoUser) => false,
            Err(error) => panic!("{error:?}"),
        };
        let own = |database: &mut Connection| {
            made(manage::create_channel(database, bob, "oyun", &mut None).map(drop))
        };
        let invite = |database: &mut Connection| {
            made(manage::create_invite(database, bob, 1, 1, &[]).map(drop))
        };
        // It does nothing, but it locks what the ban locks too.
        let myself = |database: &mut Connection| {
            made(manage::add_member(database, bob, channel, "bob", &mut None).map(drop))
        };
        let operators =
            |database: &mut Connection| match store::create_channel(database, bob, "oyun") {
                Ok(_) => true,
                Err(StoreError::Banned) => false,
                Err(error) => panic!("{error:?}"),
            };
        let all: [&(dyn Fn(&mut Connection) -> bool + Sync); 9] = [
            &sign, &add, &change, &operator, &operators, &give, &own, &invite, &myself,
        ];
        for one in all {
            // Someone else has the user's row, and both wait for it.
            for is_first in [true, false] {
                store::add_member(connection, channel, bob).expect("in");
                let held = &mut open(config);
                let mut held = held.begin(Isolation::ReadCommitted).expect("begun");
                let lock = "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE";
                held.query(lock, &[bob.into()]).expect("locked");
                thread::scope(|scope| {
                    let ban = || ban::ban(&mut open(config), bob).expect("banned");
                    let other = || one(&mut open(config));
                    let (banned, done) = if is_first {
                        let done = scope.spawn(other);
                        waiting(config, LOCKED);
                        let banned = scope.spawn(ban);
                        waiting(config, TWO_LOCKED);
                        (banned, done)
                    } else {
                        let banned = scope.spawn(ban);
                        waiting(config, LOCKED);
                        let done = scope.spawn(other);
                        waiting(config, TWO_LOCKED);
                        (banned, done)
                    };
                    held.commit().expect("over");
                    assert!(banned.join().expect("no panic"));
                    assert_eq!(done.join().expect("no panic"), is_first);
                });
                let sql = "SELECT (SELECT count(*) FROM sessions WHERE user_id = $1)
                     + (SELECT count(*) FROM channel_members WHERE user_id = $1)
                     + (SELECT count(*) FROM user_roles WHERE user_id = $1)
                     + (SELECT count(*) FROM invites WHERE made_by = $1)";
                let left = connection.query(sql, &[bob.into()]).expect("rows");
                let left: i64 = left.get(0).expect("a row").get(0).expect("a number");
                assert_eq!(left, 0);
                assert!(ban::let_back(connection, bob).expect("back"));
                role::give(connection, "bob", bob).expect("given");
            }
        }
        // Whoever gives a role in the app and whoever bans wait for each other anyway.
        assert!(roles::take(connection, ada, role, bob).expect("taken"));
    });
}

/// Both lock the invite and who is in its channel.
#[test]
fn someone_signs_up_with_an_invite_of_a_user_who_is_being_banned() {
    in_database!("duydas_b_sign_up", |config| {
        let connection = &mut open(config);
        let [bob] = make(connection, [("bob", Permissions::CREATE_INVITES)]);
        let channel = store::create_channel(connection, bob, "genel").expect("a channel");
        for (name, is_first) in [("eda", true), ("cem", false)] {
            let made = manage::create_invite(connection, bob, 1, 1, &[channel]);
            let (_, code) = made.expect("an invite");
            let held = &mut open(config);
            let mut held = held.begin(Isolation::ReadCommitted).expect("begun");
            let lock = "SELECT 1 FROM channel_members WHERE user_id = $1 FOR UPDATE";
            held.query(lock, &[bob.into()]).expect("locked");
            let signed_up = thread::scope(|scope| {
                let ban = || ban::ban(&mut open(config), bob).expect("banned");
                let sign_up = || {
                    let database = &mut open(config);
                    account::sign_up(database, name, &password(), "telefon", Some(&code)).map(drop)
                };
                let (banned, signed_up) = if is_first {
                    let signed_up = scope.spawn(sign_up);
                    waiting(config, LOCKED);
                    let banned = scope.spawn(ban);
                    waiting(config, TWO_LOCKED);
                    (banned, signed_up)
                } else {
                    let banned = scope.spawn(ban);
                    waiting(config, LOCKED);
                    let signed_up = scope.spawn(sign_up);
                    waiting(config, TWO_LOCKED);
                    (banned, signed_up)
                };
                held.commit().expect("over");
                assert!(banned.join().expect("no panic"));
                signed_up.join().expect("no panic")
            });
            if is_first {
                signed_up.expect("a user");
            } else {
                assert!(
                    matches!(signed_up, Err(AccountError::Invite)),
                    "{signed_up:?}"
                );
            }
            assert!(ban::let_back(connection, bob).expect("back"));
            role::give(connection, "bob", bob).expect("given");
            store::add_member(connection, channel, bob).expect("in");
        }
    });
}

const TWO_LOCKED: &str = "SELECT count(*) - 1 FROM pg_stat_activity
     WHERE wait_event_type = 'Lock' AND datname = current_database()";

#[test]
fn the_record_says_what_was_done_to_others() {
    in_database!("duydas_b_record", |config| {
        let connection = &mut open(config);
        let root = Permissions::ADMINISTRATOR;
        let [ada, bob] = make(
            connection,
            [("ada", root), ("bob", Permissions::MANAGE_ROLES)],
        );
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        forget(connection);
        let none = &mut None;
        manage::add_member(connection, ada, channel, "bob", none).expect("in");
        manage::add_member(connection, ada, channel, "bob", none).expect("already");
        let write = |connection: &mut Connection, id| {
            store::send_message(connection, bob, channel, [id; 16], "metin", 8000).expect("sent")
        };
        let [first, second] = [1, 2].map(|id| write(connection, id).sequence);
        // One's own things are one's own business.
        manage::delete_message(connection, bob, channel, first).expect("deleted");
        manage::delete_message(connection, ada, channel, second).expect("deleted");
        manage::delete_message(connection, ada, channel, second).expect("already");
        let role = roles::create(connection, ada, "davetçi", NONE).expect("made");
        roles::give(connection, ada, role, "bob").expect("given");
        roles::give(connection, ada, role, "bob").expect("already");
        roles::change(connection, ada, role, "başka", NONE).expect("changed");
        roles::take(connection, ada, role, bob).expect("taken");
        roles::take(connection, ada, role, bob).expect("already");
        manage::remove_member(connection, ada, channel, bob, none).expect("out");
        store::add_member(connection, channel, bob).expect("in");
        manage::remove_member(connection, bob, channel, bob, none).expect("left");
        // The operator's commands, each of which does nothing the second time.
        for _ in 0..2 {
            store::add_member(connection, channel, bob).expect("in");
        }
        for _ in 0..2 {
            store::remove_member(connection, channel, bob).expect("out");
        }
        for _ in 0..2 {
            role::give(connection, "başka", bob).expect("given");
        }
        for _ in 0..2 {
            role::take(connection, "başka", bob).expect("taken");
        }
        // Nothing is written down that did not happen.
        store::add_member(connection, channel, bob).expect("in");
        connection.batch(NO_COMMIT).expect("a trigger");
        manage::remove_member(connection, ada, channel, bob, none).expect_err("not now");
        users::ban(connection, ada, bob, none).expect_err("not now");

        let all = users::record(connection, ada, i64::MAX, 100).expect("read");
        let brief: Vec<_> = all
            .iter()
            .rev()
            .map(|entry| {
                assert_eq!((entry.user, &*entry.name), (bob, "bob"));
                assert!(entry.at_ms > 1_700_000_000_000 && entry.at.starts_with("20"));
                let of_channel = entry.channel.is_some();
                assert!(
                    entry
                        .channel
                        .iter()
                        .all(|c| *c == (channel, "genel".to_owned()))
                );
                let by = entry.by.as_deref();
                (
                    by,
                    entry.act,
                    of_channel,
                    entry.message,
                    entry.role.as_deref(),
                )
            })
            .collect();
        let ada_did = Some("ada");
        assert_eq!(
            brief,
            [
                (ada_did, Act::TOOK_IN, true, None, None),
                (ada_did, Act::DELETED_MESSAGE, true, Some(second), None),
                (ada_did, Act::GAVE_ROLE, false, None, Some("davetçi")),
                (ada_did, Act::TOOK_ROLE, false, None, Some("başka")),
                (ada_did, Act::TOOK_OUT, true, None, None),
                (None, Act::TOOK_IN, true, None, None),
                (None, Act::TOOK_IN, true, None, None),
                (None, Act::TOOK_OUT, true, None, None),
                (None, Act::GAVE_ROLE, false, None, Some("başka")),
                (None, Act::TOOK_ROLE, false, None, Some("başka")),
                (None, Act::TOOK_IN, true, None, None),
            ]
        );
        // Page by page.
        let page = users::record(connection, ada, i64::MAX, 3).expect("read");
        assert_eq!(page, all[..3]);
        let page = users::record(connection, ada, page[2].id, 3).expect("read");
        assert_eq!(page, all[3..6]);

        // It is not kept for ever.
        let age = "UPDATE moderation SET at = at - $2::integer * interval '1 day' WHERE id = $1";
        let [.., younger, oldest] = &all[..] else {
            panic!("{all:?}");
        };
        let old = [
            (oldest.id, KEPT_FOR_DAYS + 1),
            (younger.id, KEPT_FOR_DAYS - 1),
        ];
        for (id, days) in old {
            connection
                .execute(age, &[id.into(), days.into()])
                .expect("older");
        }
        assert_eq!(record::clear(connection).expect("cleared"), 1);
        // Also if there are more than one statement takes away.
        let many = "INSERT INTO moderation (at, act, user_id)
             SELECT now() - interval '400 days', 6, $1 FROM generate_series(1, 5500)";
        connection.execute(many, &[bob.into()]).expect("many");
        assert_eq!(record::clear(connection).expect("cleared"), 5500);
        let left = users::record(connection, ada, i64::MAX, 100).expect("read");
        assert_eq!(left.len(), all.len() - 1);
        assert!(left.iter().all(|entry| entry.id != oldest.id));
    });
}

type TakeOut<'a> = dyn Fn(&mut Connection) -> Result<(), ManageError> + Sync + 'a;

/// The operator gives someone a role while a ban waits for it.
#[test]
fn someone_who_is_above_by_then_is_not_taken_out() {
    in_database!("duydas_b_by_then", |config| {
        let connection = &mut open(config);
        let [ada, bob] = make(connection, [("ada", KICK | BAN), ("bob", NONE)]);
        store::create_channel(connection, bob, "genel").expect("a channel");
        role::create(connection, "yönetici", Permissions::ADMINISTRATOR).expect("made");
        let kick = |database: &mut Connection| remove(database, ada, bob);
        let ban = |database: &mut Connection| ban(database, ada, bob).map(drop);
        let both: [&TakeOut<'_>; 2] = [&kick, &ban];
        for take_out in both {
            let held = &mut open(config);
            let mut held = held.begin(Isolation::ReadCommitted).expect("begun");
            let lock = "SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE";
            held.query(lock, &[bob.into()]).expect("locked");
            let give = "INSERT INTO user_roles (user_id, role_id)
                 SELECT $1, id FROM roles WHERE name = 'yönetici'";
            held.execute(give, &[bob.into()]).expect("given");
            let refused = thread::scope(|scope| {
                let refused = scope.spawn(|| take_out(&mut open(config)));
                waiting(config, LOCKED);
                held.commit().expect("over");
                refused.join().expect("no panic")
            });
            assert!(matches!(refused, Err(ManageError::NoRole)), "{refused:?}");
            assert_eq!(store::channels(connection, bob).expect("read").len(), 1);
            assert!(role::take(connection, "yönetici", bob).expect("taken"));
        }
    });
}

#[test]
fn the_app_gets_only_the_last_ones_of_very_many_bans() {
    in_database!("duydas_b_many", |config| {
        let connection = &mut open(config);
        let may = BAN | Permissions::MANAGE_ROLES;
        let [ada, bob] = make(connection, [("ada", may), ("bob", NONE)]);
        let count = |connection: &mut Connection| {
            let roles = role::list(connection).expect("read");
            let everyone = roles.iter().find(|role| role.name == "everyone");
            let users = everyone.expect("a role").users;
            let there = &roles::list(connection, ada).expect("read")[0];
            assert!(there.is_everyone && there.users == users, "{there:?}");
            users
        };
        assert_eq!(count(connection), 2);
        let many = "INSERT INTO users (name, password, banned_at)
             SELECT 'u' || n, '', now() - n * interval '1 minute' FROM generate_series(1, $1) n";
        let most = i32::try_from(users::MOST_BANS).expect("small");
        connection
            .execute(many, &[(most - 1).into()])
            .expect("many");
        // Whoever is banned is none of those who may do what everyone may.
        assert_eq!(count(connection), 2);
        let (bans, more) = users::bans(connection, ada).expect("read");
        assert_eq!((bans.len(), more), (users::MOST_BANS as usize - 1, false));
        assert!(ban(connection, ada, bob).expect("banned"));
        let (bans, more) = users::bans(connection, ada).expect("read");
        assert_eq!((bans.len(), more), (users::MOST_BANS as usize, false));
        assert_eq!((&*bans[0].name, &*bans[1].name), ("bob", "u1"));
        let one = "INSERT INTO users (name, password, banned_at) VALUES ('son', '', now())";
        connection.execute(one, &[]).expect("one more");
        let (bans, more) = users::bans(connection, ada).expect("read");
        assert_eq!((bans.len(), more), (users::MOST_BANS as usize, true));
        // The operator sees them all.
        let all = ban::list(connection).expect("read");
        assert_eq!(all.len(), users::MOST_BANS as usize + 1);
    });
}

/// Whoever takes away invites because of a ban, and the cleaning, could wait for each other.
#[test]
fn an_invite_that_is_just_taken_away_is_not_waited_for() {
    in_database!("duydas_b_invites", |config| {
        let connection = &mut open(config);
        let [ada] = make(connection, [("ada", Permissions::CREATE_INVITES)]);
        for _ in 0..2 {
            manage::create_invite(connection, ada, 1, 1, &[]).expect("made");
        }
        let old = "UPDATE invites SET until = now() - interval '1 day'";
        connection.batch(old).expect("older");
        let held = &mut open(config);
        let mut held = held.begin(Isolation::ReadCommitted).expect("begun");
        let one = "SELECT id FROM invites ORDER BY id LIMIT 1 FOR UPDATE";
        held.query(one, &[]).expect("locked");
        assert_eq!(invite::clear(connection).expect("cleared"), 1);
        drop(held);
        assert_eq!(invite::clear(connection).expect("cleared"), 1);
    });
}

/// The gateway has to look then, as with other changes.
#[test]
fn a_ban_of_which_nobody_knows_is_told() {
    in_database!("duydas_b_unknown", |config| {
        let connection = &mut open(config);
        let [ada, bob] = make(
            connection,
            [("ada", Permissions::ADMINISTRATOR), ("bob", NONE)],
        );
        store::create_channel(connection, bob, "genel").expect("a channel");
        connection.batch(NO_COMMIT).expect("a trigger");
        for act in [
            |database: &mut Connection, by, user, changed: &mut _| {
                users::remove(database, by, user, changed)
            },
            |database: &mut Connection, by, user, changed: &mut _| {
                users::ban(database, by, user, changed).map(drop)
            },
        ] {
            let mut changed = None;
            let failed = act(connection, ada, bob, &mut changed);
            assert!(
                matches!(failed, Err(ManageError::Database(_))),
                "{failed:?}"
            );
            assert_eq!(changed, Some(bob));
        }
        assert_eq!(ban::list(connection).expect("read"), []);
        sign_in(connection, bob).expect("not banned");
    });
}
