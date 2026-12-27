//! Roles against a real PostgreSQL (ADR 0086), as in `store.rs`.

mod common;

use std::thread;

use common::{in_database, open, waiting};
use duydas_core::permissions::Permissions;
use duydas_postgres::{Connection, Isolation};
use duydas_server::account;
use duydas_server::password::Stored;
use duydas_server::role::{self, Role, RoleError};
use duydas_server::store::{self, StoreError};

const WRITE: Permissions = Permissions::SEND_MESSAGES;
const NOTHING: Permissions = Permissions::empty();

fn user(connection: &mut Connection, name: &str) -> i64 {
    account::create(connection, name, &Stored::new("one".to_owned())).expect("a user")
}

#[test]
fn only_a_role_with_the_permission_lets_someone_write() {
    in_database!("duydas_r_write", |config| {
        let connection = &mut open(config);
        let (ada, bob) = (user(connection, "ada"), user(connection, "bob"));
        let channel = store::create_channel(connection, ada, "Genel").expect("a channel");
        store::add_member(connection, channel, bob).expect("added");
        let mut id = 0;
        let mut writes = |connection: &mut Connection, user| {
            id += 1;
            match store::send_message(connection, user, channel, [id; 16], "selam", 100) {
                Ok(sent) => sent.new,
                Err(StoreError::NoRole | StoreError::NotAllowed) => false,
                Err(error) => panic!("{error}"),
            }
        };
        assert!(writes(connection, ada), "as before there were roles");

        role::set(connection, "everyone", NOTHING).expect("set");
        assert!(!writes(connection, ada));
        // What is written already is not refused when it is sent again.
        let again = store::send_message(connection, ada, channel, [1; 16], "selam", 100);
        assert!(!again.expect("the first one").new);
        // The history is there for all who are in the channel.
        let read = store::events_after(connection, ada, channel, 0, 10);
        assert_eq!(read.expect("read").len(), 1);

        role::create(connection, "yazar", WRITE).expect("made");
        role::create(connection, "boş", NOTHING).expect("made");
        assert!(!writes(connection, ada), "nobody has it");
        for (name, right) in [("boş", false), ("yazar", true)] {
            assert!(role::give(connection, name, ada).expect("given"));
            assert_eq!(writes(connection, ada), right, "{name}");
            assert!(!writes(connection, bob), "only for one");
        }
        assert!(role::take(connection, "yazar", ada).expect("taken"));
        assert!(!writes(connection, ada));

        // Other permissions, also those of a newer server, do not let anyone write, and do no harm.
        for (bits, right) in [
            (!(2 | 1 << 63), false),
            (1 << 20, false),
            (2 | 1 << 20, true),
        ] {
            let bits: u64 = bits;
            let sql = "UPDATE roles SET permissions = $1 WHERE name = 'boş'";
            connection
                .execute(sql, &[bits.cast_signed().into()])
                .expect("set");
            assert_eq!(writes(connection, ada), right, "{bits:x}");
        }
        assert!(role::take(connection, "boş", ada).expect("taken"));

        // An administrator may do everything, but writes only where they are.
        role::create(connection, "yönetici", Permissions::ADMINISTRATOR).expect("made");
        role::give(connection, "yönetici", bob).expect("given");
        assert!(writes(connection, bob));
        store::remove_member(connection, channel, bob).expect("removed");
        assert!(!writes(connection, bob));
        store::add_member(connection, channel, bob).expect("added");
        role::remove(connection, "yönetici").expect("removed");
        assert!(!writes(connection, bob));
        role::set(connection, "everyone", WRITE).expect("set");
        assert!(writes(connection, bob));
    });
}

#[test]
fn roles_are_made_given_and_removed() {
    in_database!("duydas_r_roles", |config| {
        let connection = &mut open(config);
        let (ada, bob) = (user(connection, "ada"), user(connection, "bob"));
        let role = |name: &str, permissions, users| Role {
            name: name.to_owned(),
            permissions,
            users,
        };
        let everyone = role("everyone", WRITE | Permissions::ATTACH_FILES, 2);
        let all = role::list(connection).expect("read");
        assert_eq!(all, std::slice::from_ref(&everyone));

        role::create(connection, "yazar", WRITE).expect("made");
        role::create(connection, "boş", NOTHING).expect("made");
        assert!(role::give(connection, "yazar", ada).expect("given"));
        assert!(!role::give(connection, "yazar", ada).expect("had it"));
        assert!(role::give(connection, "yazar", bob).expect("given"));
        assert!(role::give(connection, "boş", bob).expect("given"));
        assert!(!role::take(connection, "boş", ada).expect("had it not"));
        role::set(connection, "yazar", Permissions::ADMINISTRATOR).expect("set");
        let all = role::list(connection).expect("read");
        let administrator = role("yazar", Permissions::ADMINISTRATOR, 2);
        assert_eq!(
            all,
            [everyone.clone(), administrator, role("boş", NOTHING, 1)]
        );
        role::remove(connection, "yazar").expect("removed");
        let all = role::list(connection).expect("read");
        assert_eq!(all, [everyone, role("boş", NOTHING, 1)]);

        let name = role::create(connection, " a", NOTHING);
        assert!(matches!(name, Err(RoleError::Name(_))), "{name:?}");
        for taken in ["boş", "everyone", "Everyone"] {
            let taken = role::create(connection, taken, NOTHING);
            assert!(matches!(taken, Err(RoleError::NameTaken)), "{taken:?}");
        }
        let unused = Permissions::SPEAK;
        for result in [
            role::create(connection, "yeni", WRITE | unused),
            role::set(connection, "boş", WRITE | unused),
        ] {
            assert!(
                matches!(result, Err(RoleError::NotInUse(p)) if p == unused),
                "{result:?}"
            );
        }
        for (name, right) in [("everyone", false), ("yazar", true)] {
            for result in [
                role::remove(connection, name),
                role::give(connection, name, ada).map(drop),
                role::take(connection, name, ada).map(drop),
            ] {
                let fits = match &result {
                    Err(RoleError::None(none)) => right && none == name,
                    Err(RoleError::Everyone) => !right,
                    _ => false,
                };
                assert!(fits, "{name}: {result:?}");
            }
        }
        let all = role::set(connection, "everyone", WRITE | Permissions::ADMINISTRATOR);
        assert!(matches!(all, Err(RoleError::AllAdministrators)), "{all:?}");
        let list = role::list(connection).expect("read");
        assert_eq!(
            list[0].permissions,
            WRITE | Permissions::ATTACH_FILES,
            "as it was"
        );
        let none = role::set(connection, "yazar", WRITE);
        assert!(matches!(none, Err(RoleError::None(_))), "{none:?}");
        assert!(
            role::give(connection, "boş", 99).is_err(),
            "there is no such user"
        );
    });
}

const LOCKED: &str = "SELECT count(*) FROM pg_stat_activity
     WHERE datname = current_database() AND wait_event_type = 'Lock'";

/// While a message waits to know whether its author is in the channel, their role is taken.
#[test]
fn a_role_that_is_taken_while_a_message_waits_does_not_count() {
    in_database!("duydas_r_late", |config| {
        let connection = &mut open(config);
        let ada = user(connection, "ada");
        let channel = store::create_channel(connection, ada, "Genel").expect("a channel");
        for (id, written) in [(1, false), (2, true)] {
            role::set(connection, "everyone", WRITE).expect("set");
            let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
            other
                .batch("SELECT 1 FROM channel_members FOR UPDATE")
                .expect("locked");
            thread::scope(|scope| {
                let writer = scope.spawn(move || {
                    store::send_message(&mut open(config), ada, channel, [id; 16], "selam", 100)
                });
                waiting(config, LOCKED);
                other
                    .batch("UPDATE roles SET permissions = 0")
                    .expect("taken");
                if written {
                    // The first try of the same message came through before that.
                    other
                        .batch(
                            "UPDATE channels SET last_sequence = 1;
                             INSERT INTO events SELECT id, 1, 1 FROM channels;
                             INSERT INTO messages SELECT channels.id, 1, users.id,
                                 '02020202-0202-0202-0202-020202020202', now(), 'selam'
                             FROM channels, users",
                        )
                        .expect("written");
                }
                other.commit().expect("done");
                let sent = writer.join().expect("no panic");
                if written {
                    assert!(!sent.expect("the first one").new);
                } else {
                    assert!(matches!(sent, Err(StoreError::NoRole)), "{sent:?}");
                }
            });
        }
    });
}

#[test]
fn a_role_that_is_removed_meanwhile_is_not_given() {
    in_database!("duydas_r_gone", |config| {
        let connection = &mut open(config);
        let ada = user(connection, "ada");
        role::create(connection, "yazar", WRITE).expect("made");
        let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
        other
            .batch("DELETE FROM roles WHERE NOT is_everyone")
            .expect("removed");
        thread::scope(|scope| {
            let giver = scope.spawn(move || role::give(&mut open(config), "yazar", ada));
            waiting(config, LOCKED);
            other.commit().expect("done");
            let given = giver.join().expect("no panic");
            assert!(matches!(given, Err(RoleError::None(_))), "{given:?}");
        });
    });
}
