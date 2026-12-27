//! Running the server from the app, against a real PostgreSQL (ADR 0087), as in `store.rs`.

mod common;

use std::collections::BTreeSet;
use std::thread;

use common::{NO_COMMIT, in_database, open, waiting};
use duydas_core::Emoji;
use duydas_core::permissions::Permissions;
use duydas_postgres::{Connection, Isolation};
use duydas_proto::requests::Reaction;
use duydas_proto::v1::{Event, EventKind, ReactionChanged};
use duydas_server::account::{self, AccountError};
use duydas_server::invite::{self, InviteError};
use duydas_server::manage::roles::{self, MOST_ROLES};
use duydas_server::manage::{
    self, MOST_CHANNELS, MOST_IN_INVITE, MOST_INVITES, MOST_MADE, ManageError, Me,
};
use duydas_server::password::Stored;
use duydas_server::role::{self, RoleError};
use duydas_server::store::{self, StoreError};

const MANAGE: Permissions = Permissions::MANAGE_CHANNELS;
const INVITE: Permissions = Permissions::CREATE_INVITES;

fn user(connection: &mut Connection, name: &str) -> i64 {
    account::create(connection, name, &Stored::new("one".to_owned())).expect("a user")
}

/// Users, of whom each has a role of their own with these permissions.
fn users<const N: usize>(connection: &mut Connection, all: [(&str, Permissions); N]) -> [i64; N] {
    all.map(|(name, permissions)| {
        let id = user(connection, name);
        role::create(connection, name, permissions).expect("a role");
        role::give(connection, name, id).expect("given");
        id
    })
}

fn names(members: Result<Vec<(i64, String)>, ManageError>) -> Vec<String> {
    let members = members.expect("read");
    members.into_iter().map(|(_, name)| name).collect()
}

fn create_channel(database: &mut Connection, user: i64, name: &str) -> Result<i64, ManageError> {
    let mut changed = None;
    let made = manage::create_channel(database, user, name, &mut changed);
    assert_eq!(changed, made.is_ok().then_some(user));
    made
}

/// Gives the new one's number if they were not in it.
fn add_member(
    database: &mut Connection,
    user: i64,
    channel: i64,
    name: &str,
) -> Result<Option<i64>, ManageError> {
    let mut changed = None;
    let added = manage::add_member(database, user, channel, name, &mut changed);
    assert_eq!(changed.is_some(), matches!(added, Ok(true)));
    added.map(|_| changed)
}

fn remove_member(
    database: &mut Connection,
    user: i64,
    channel: i64,
    member: i64,
) -> Result<bool, ManageError> {
    let mut changed = None;
    let removed = manage::remove_member(database, user, channel, member, &mut changed);
    assert_eq!(changed, matches!(removed, Ok(true)).then_some(member));
    removed
}

/// Those for whom there is a note for the server that runs. It takes them away.
fn noted(connection: &mut Connection) -> Vec<i64> {
    let mut noted = Vec::new();
    for (user, changes) in store::changed_users(connection).expect("read") {
        store::forget_change(connection, user, changes).expect("forgotten");
        noted.push(user);
    }
    noted.sort_unstable();
    noted
}

#[test]
fn whoever_may_makes_channels_and_takes_people_in() {
    in_database!("duydas_m_channels", |config| {
        let connection = &mut open(config);
        let none = Permissions::empty();
        let [ada, bob, cem, root] = users(
            connection,
            [
                ("ada", MANAGE),
                ("bob", none),
                ("cem", MANAGE),
                ("root", Permissions::ADMINISTRATOR),
            ],
        );
        let me = |name: &str, permissions| Me {
            name: name.to_owned(),
            permissions: Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES | permissions,
            has_authenticator: false,
        };
        assert_eq!(
            manage::me(connection, ada).expect("read"),
            me("ada", MANAGE)
        );
        assert_eq!(manage::me(connection, bob).expect("read"), me("bob", none));
        let all = manage::me(connection, root).expect("read").permissions;
        assert_eq!(all, Permissions::all());

        let no = create_channel(connection, bob, "Bob");
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        let wrong = create_channel(connection, ada, " a");
        assert!(
            matches!(wrong, Err(ManageError::ChannelName(_))),
            "{wrong:?}"
        );
        assert_eq!(noted(connection), []);
        let channel = create_channel(connection, ada, "Genel").expect("made");
        assert_eq!(noted(connection), [ada]);
        assert_eq!(names(manage::members(connection, ada, channel)), ["ada"]);

        // Nobody gets into a channel by a role or by being in another one, nor learns who is in it.
        create_channel(connection, cem, "Cem").expect("made");
        assert_eq!(noted(connection), [cem]);
        for stranger in [bob, cem, root] {
            for no in [
                manage::members(connection, stranger, channel).map(drop),
                add_member(connection, stranger, channel, "cem").map(drop),
                remove_member(connection, stranger, channel, ada).map(drop),
                remove_member(connection, stranger, channel, stranger).map(drop),
            ] {
                assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
            }
        }
        let add = add_member(connection, ada, channel, "bob");
        assert_eq!(add.expect("added"), Some(bob));
        assert_eq!(noted(connection), [bob]);
        let again = add_member(connection, ada, channel, "bob");
        assert_eq!(again.expect("was in it"), None);
        let nobody = add_member(connection, ada, channel, "derya");
        assert!(matches!(nobody, Err(ManageError::NoUser)), "{nobody:?}");
        assert_eq!(noted(connection), []);

        // To be in it is not enough either.
        for no in [
            add_member(connection, bob, channel, "cem").map(drop),
            add_member(connection, bob, channel, "derya").map(drop),
            remove_member(connection, bob, channel, ada).map(drop),
        ] {
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }
        assert_eq!(
            names(manage::members(connection, bob, channel)),
            ["ada", "bob"]
        );
        assert!(remove_member(connection, bob, channel, bob).expect("left"));
        assert_eq!(noted(connection), [bob]);
        for name in ["cem", "root"] {
            add_member(connection, ada, channel, name).expect("added");
        }
        assert!(!remove_member(connection, cem, channel, bob).expect("was out"));
        // Nobody takes out someone who may do as much or more.
        for above in [ada, root] {
            let no = remove_member(connection, cem, channel, above);
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }
        assert!(remove_member(connection, root, channel, ada).expect("removed"));
        let left = manage::members(connection, cem, channel);
        assert_eq!(names(left), ["cem", "root"]);
        assert_eq!(noted(connection), [ada, cem, root]);

        // Once the role is gone, so is what it allowed.
        role::take(connection, "cem", cem).expect("taken");
        let no = add_member(connection, cem, channel, "ada");
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        role::give(connection, "cem", cem).expect("given");

        // One user alone cannot use up the room for all.
        for _ in 1..MOST_MADE {
            create_channel(connection, cem, "bir tane daha").expect("made");
        }
        let more = create_channel(connection, cem, "bir daha");
        assert!(matches!(more, Err(ManageError::TooMany)), "{more:?}");
        let there = 1 + MOST_MADE;
        let sql = "INSERT INTO channels (name) SELECT 'x' FROM generate_series(1, $1::bigint)";
        connection
            .execute(sql, &[(MOST_CHANNELS - there - 1).into()])
            .expect("many");
        create_channel(connection, ada, "son").expect("the last one");
        let more = create_channel(connection, root, "bir daha");
        assert!(matches!(more, Err(ManageError::TooMany)), "{more:?}");
    });
}

#[test]
fn whoever_may_invites_into_their_channels() {
    in_database!("duydas_m_invites", |config| {
        let connection = &mut open(config);
        let [ada, bob, cem, root] = users(
            connection,
            [
                ("ada", INVITE),
                ("bob", MANAGE),
                ("cem", INVITE),
                ("root", Permissions::ADMINISTRATOR),
            ],
        );
        let [here, there] = [ada, bob]
            .map(|user| store::create_channel(connection, user, "Genel").expect("a channel"));
        let no = manage::create_invite(connection, bob, 1, 1, &[]);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        for (user, channel) in [(ada, there), (root, here), (ada, 99)] {
            let no = manage::create_invite(connection, user, 1, 1, &[channel]);
            assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        }
        for (uses, days) in [(0, 1), (1, 0), (i32::MAX, 1), (1, i32::MAX)] {
            let no = manage::create_invite(connection, ada, uses, days, &[]);
            let fits = matches!(
                no,
                Err(ManageError::Invite(InviteError::Uses | InviteError::Days))
            );
            assert!(fits, "{no:?}");
        }
        let long = manage::create_invite(connection, ada, 1, 1, &[here; MOST_IN_INVITE + 1]);
        assert!(matches!(long, Err(ManageError::TooMany)), "{long:?}");
        assert_eq!(invite::list(connection).expect("read"), []);

        // Named twice is as good as once.
        let (first, code) =
            manage::create_invite(connection, ada, 2, 7, &[here, here]).expect("made");
        assert!(invite::holds(connection, &code).expect("read"));
        let (second, _) = manage::create_invite(connection, cem, 1, 1, &[]).expect("made");
        invite::create(connection, 1, 1, &[there]).expect("the operator's");
        let mut of = |user| {
            let invites = manage::invites(connection, user).expect("read");
            invites
                .into_iter()
                .map(|invite| (invite.uses_left, invite.channels, invite.made_by))
                .collect::<Vec<_>>()
        };
        let made_by = |name: &str| Some(name.to_owned());
        assert_eq!(of(ada), [(2, vec![here], made_by("ada"))]);
        assert_eq!(of(cem), [(1, vec![], made_by("cem"))]);
        assert_eq!(of(bob), []);
        let operator = (1, vec![there], None);
        let all = [
            (2, vec![here], made_by("ada")),
            (1, vec![], made_by("cem")),
            operator,
        ];
        assert_eq!(of(root), all);
        let read = &invite::list(connection).expect("read")[0];
        let sql =
            "SELECT (extract(epoch FROM until) * 1000)::bigint FROM invites ORDER BY id LIMIT 1";
        let until = connection.query_optional(sql, &[], |row| row.get::<i64>(0));
        let until = until.expect("read").expect("a time").cast_unsigned();
        assert!(read.until_ms.abs_diff(until) <= 1, "{read:?}");

        for (user, id) in [(cem, first), (ada, second), (ada, 99), (bob, first)] {
            let no = manage::remove_invite(connection, user, id);
            assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        }
        // Whoever may not invite any more can still take back what they made.
        role::take(connection, "ada", ada).expect("taken");
        assert!(!invite::holds(connection, &code).expect("read"));
        let holds = manage::invites(connection, root).expect("read");
        let holds: Vec<_> = holds.iter().map(|invite| invite.holds).collect();
        assert_eq!(
            holds,
            [false, true, true],
            "ada's, cem's and the operator's"
        );
        let no = manage::create_invite(connection, ada, 1, 1, &[here]);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        manage::remove_invite(connection, ada, first).expect("taken back");
        assert!(!invite::holds(connection, &code).expect("read"));
        manage::remove_invite(connection, root, second).expect("anyone's");

        for _ in 0..MOST_INVITES {
            manage::create_invite(connection, cem, 1, 1, &[]).expect("made");
        }
        let more = manage::create_invite(connection, cem, 1, 1, &[]);
        assert!(matches!(more, Err(ManageError::TooMany)), "{more:?}");
        // Those that do not hold any more do not count.
        let sql = "UPDATE invites SET until = clock_timestamp()
             WHERE id = (SELECT max(id) FROM invites)";
        connection.execute(sql, &[]).expect("late");
        manage::create_invite(connection, cem, 1, 1, &[]).expect("made");
        let sql = "UPDATE invites SET uses_left = 0 WHERE id = (SELECT max(id) FROM invites)";
        connection.execute(sql, &[]).expect("used up");
        manage::create_invite(connection, cem, 1, 1, &[]).expect("made");
        manage::create_invite(connection, root, 1, 1, &[]).expect("not cem's");
    });
}

/// Whoever lost their role, or was taken out of a channel, does not come back or bring others with
/// an invite from before.
#[test]
fn an_invite_is_worth_what_its_maker_may() {
    in_database!("duydas_m_makers", |config| {
        let connection = &mut open(config);
        let [ada, bob] = users(connection, [("ada", MANAGE | INVITE), ("bob", INVITE)]);
        let [first, second] = ["Genel", "Gizli"]
            .map(|name| create_channel(connection, ada, name).expect("a channel"));
        for channel in [first, second] {
            add_member(connection, ada, channel, "bob").expect("added");
        }
        let channels = [first, second];
        let (_, code) = manage::create_invite(connection, bob, 5, 1, &channels).expect("made");
        let sign_up = |connection: &mut Connection, name: &str| {
            let password = Stored::new("one".to_owned());
            account::sign_up(connection, name, &password, "telefon", Some(&code))?;
            let user = account::user_named(connection, name)?.expect("the user");
            let channels = store::channels(connection, user).expect("read");
            Ok::<_, AccountError>(channels.iter().map(|(id, _)| *id).collect::<Vec<_>>())
        };
        assert_eq!(sign_up(connection, "cem").expect("in both"), channels);
        remove_member(connection, ada, second, bob).expect("removed");
        assert_eq!(sign_up(connection, "derya").expect("in one"), [first]);

        role::take(connection, "bob", bob).expect("taken");
        assert!(!invite::list(connection).expect("read")[0].holds);
        let no = sign_up(connection, "efe");
        assert!(matches!(no, Err(AccountError::Invite)), "{no:?}");
        assert_eq!(account::user_named(connection, "efe").expect("read"), None);
        role::give(connection, "bob", bob).expect("given");
        assert_eq!(sign_up(connection, "efe").expect("again"), [first]);
        let left = &invite::list(connection).expect("read")[0];
        assert!(left.holds);
        assert_eq!(left.uses_left, 2, "what was refused does not count");
    });
}

const LOCKED: &str = "SELECT count(*) FROM pg_stat_activity
     WHERE datname = current_database() AND wait_event_type = 'Lock'";

/// Whether two do.
const TWO_LOCKED: &str = "SELECT count(*) - 1 FROM pg_stat_activity
     WHERE datname = current_database() AND wait_event_type = 'Lock'";

/// While someone is being taken out of a channel, what they do there waits, and then is not done.
#[test]
fn whoever_is_being_taken_out_changes_nothing_more() {
    in_database!("duydas_m_late", |config| {
        let connection = &mut open(config);
        let all = Permissions::ADMINISTRATOR;
        let [ada, bob, _] = users(connection, [("ada", all), ("bob", MANAGE), ("cem", all)]);
        let channel = create_channel(connection, ada, "Genel").expect("made");
        add_member(connection, ada, channel, "bob").expect("added");
        let (_, code) = manage::create_invite(connection, ada, 1, 1, &[channel]).expect("made");
        type Late = fn(&mut Connection, i64, i64, i64) -> Result<(), ManageError>;
        let late: [Late; 2] = [
            |database, ada, _, channel| add_member(database, ada, channel, "cem").map(drop),
            |database, ada, bob, channel| remove_member(database, ada, channel, bob).map(drop),
        ];
        let out = "DELETE FROM channel_members WHERE user_id = $1";
        for late in late {
            store::add_member(connection, channel, ada).expect("there");
            let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
            other.execute(out, &[ada.into()]).expect("taken out");
            thread::scope(|scope| {
                let ada = scope.spawn(move || late(&mut open(config), ada, bob, channel));
                waiting(config, LOCKED);
                other.commit().expect("done");
                let no = ada.join().expect("no panic");
                assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
            });
            let left = manage::members(connection, bob, channel);
            assert_eq!(names(left), ["bob"]);
        }

        // Nor does their invite lead there any more.
        store::add_member(connection, channel, ada).expect("there");
        let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
        other.execute(out, &[ada.into()]).expect("taken out");
        thread::scope(|scope| {
            let derya = scope.spawn(|| {
                let password = Stored::new("one".to_owned());
                let database = &mut open(config);
                account::sign_up(database, "derya", &password, "telefon", Some(&code)).map(drop)
            });
            waiting(config, LOCKED);
            other.commit().expect("done");
            derya.join().expect("no panic").expect("a user");
        });
        assert_eq!(names(manage::members(connection, bob, channel)), ["bob"]);
    });
}

/// What someone does in a channel holds a lock that only one at a time gets. If many could share it,
/// they would keep whoever takes them out waiting for ever.
#[test]
fn many_requests_do_not_keep_someone_in() {
    in_database!("duydas_m_flood", |config| {
        let connection = &mut open(config);
        let [ada, bob] = users(
            connection,
            [("ada", Permissions::ADMINISTRATOR), ("bob", MANAGE)],
        );
        let channel = create_channel(connection, ada, "Genel").expect("made");
        let (_, code) = manage::create_invite(connection, ada, 1, 1, &[channel]).expect("made");
        let code = &code;
        let add = move || {
            let added = add_member(&mut open(config), ada, channel, "bob");
            assert_eq!(added.expect("added"), Some(bob));
        };
        let sign_up = move || {
            let password = Stored::new("one".to_owned());
            account::sign_up(&mut open(config), "cem", &password, "telefon", Some(code))
                .expect("a user");
        };
        let requests: [&(dyn Fn() + Sync); 2] = [&add, &sign_up];
        for request in requests {
            let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
            let shared = "SELECT 1 FROM channel_members WHERE user_id = $1 FOR SHARE";
            other.query(shared, &[ada.into()]).expect("locked");
            thread::scope(|scope| {
                scope.spawn(request);
                waiting(config, LOCKED);
                other.commit().expect("done");
            });
        }
        let left = manage::members(connection, ada, channel);
        assert_eq!(names(left), ["ada", "bob", "cem"]);
    });
}

#[test]
fn taking_someone_out_locks_no_more_than_it_may() {
    in_database!("duydas_m_locks", |config| {
        let connection = &mut open(config);
        let none = Permissions::empty();
        let [ada, bob, cem, derya] = users(
            connection,
            [
                ("ada", MANAGE),
                ("bob", none),
                ("cem", MANAGE),
                ("derya", none),
            ],
        );
        let channel = create_channel(connection, ada, "Genel").expect("made");
        add_member(connection, ada, channel, "derya").expect("added");
        let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
        let lock = "SELECT 1 FROM channel_members WHERE user_id = $1 FOR UPDATE";
        other.query(lock, &[ada.into()]).expect("locked");
        // Those who may not do this do not wait, so they do not hold up others either.
        let third = &mut open(config);
        let stranger = remove_member(third, cem, channel, ada);
        assert!(
            matches!(stranger, Err(ManageError::NotThere)),
            "{stranger:?}"
        );
        let no = remove_member(third, derya, channel, ada);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");

        // Someone who comes in while this waits has no lock, and stays.
        thread::scope(|scope| {
            let removed = scope.spawn(|| remove_member(&mut open(config), ada, channel, bob));
            waiting(config, LOCKED);
            store::add_member(third, channel, bob).expect("came in");
            other.commit().expect("done");
            let removed = removed.join().expect("no panic");
            assert!(!removed.expect("was not in it"));
        });
        let left = manage::members(connection, ada, channel);
        assert_eq!(names(left), ["ada", "bob", "derya"]);
    });
}

fn write(connection: &mut Connection, author: i64, channel: i64, id: u8) -> i64 {
    let sent = store::send_message(connection, author, channel, [id; 16], "metin", 8000);
    sent.expect("sent").sequence
}

/// The numbers of the messages that are read, and what each event says: the message that it
/// deletes, if it is one of those.
fn read(connection: &mut Connection, user: i64, channel: i64) -> (Vec<i64>, Vec<Option<u64>>) {
    let events = store::events_after(connection, user, channel, 0, 100).expect("events");
    let events = events.into_iter().map(|event| match event.kind {
        Some(EventKind::MessageCreated(_)) => None,
        Some(EventKind::MessageDeleted(deleted)) => Some(deleted.sequence),
        _ => panic!("neither"),
    });
    let messages = store::messages_before(connection, user, channel, i64::MAX, 100);
    let numbers = messages.expect("messages").iter().map(|m| m.0).collect();
    (numbers, events.collect())
}

#[test]
fn a_message_is_deleted_by_its_author_or_from_above() {
    in_database!("duydas_m_delete", |config| {
        let connection = &mut open(config);
        let messages = Permissions::MANAGE_MESSAGES;
        let [ada, bob, cem, root, dee, eda] = users(
            connection,
            [
                ("ada", messages),
                ("bob", Permissions::empty()),
                ("cem", messages),
                ("root", Permissions::ADMINISTRATOR),
                ("dee", MANAGE | INVITE),
                ("eda", MANAGE | INVITE),
            ],
        );
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        for member in [bob, cem, root, eda] {
            store::add_member(connection, channel, member).expect("in");
        }
        let written = [(bob, 1), (bob, 2), (ada, 3), (cem, 4)]
            .map(|(author, id)| write(connection, author, channel, id));
        assert_eq!(written, [1, 2, 3, 4]);
        let mut delete = |user, message| manage::delete_message(connection, user, channel, message);
        // To be above someone is not enough either.
        for (user, message) in [(bob, 3), (ada, 4), (cem, 3), (eda, 1)] {
            let no = delete(user, message);
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }
        // Neither who is not in the channel learns anything, nor is there a message 5.
        for (user, message) in [(dee, 1), (dee, 9), (ada, 5), (ada, 0), (ada, i64::MAX)] {
            let no = delete(user, message);
            assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        }
        assert_eq!(delete(bob, 1).expect("their own"), Some(5));
        assert_eq!(delete(ada, 2).expect("from above"), Some(6));
        assert_eq!(delete(root, 4).expect("from above"), Some(7));
        for (user, message) in [(bob, 1), (bob, 2), (ada, 1)] {
            assert_eq!(delete(user, message).expect("gone"), None);
        }
        let no = delete(ada, 5);
        assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        let other = store::create_channel(connection, ada, "öteki").expect("a channel");
        let no = manage::delete_message(connection, ada, other, 3);
        assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        let (numbers, events) = read(connection, bob, channel);
        assert_eq!(numbers, [3]);
        let [one, two, four] = [1, 2, 4].map(Some);
        assert_eq!(events, [one, two, None, four, one, two, four]);
        // The text is gone, and it is known who did it.
        let sql =
            "SELECT sequence, content IS NULL, deleted_by, deleted_at >= created_at FROM messages
             WHERE deleted_at IS NOT NULL ORDER BY sequence";
        let rows = connection.query(sql, &[]).expect("rows");
        let rows: Vec<(i64, bool, i64, bool)> = rows
            .iter()
            .map(|row| {
                let get = |at| row.get(at).expect("a number");
                (
                    get(0),
                    row.get(1).expect("whether"),
                    get(2),
                    row.get(3).expect("a time"),
                )
            })
            .collect();
        let gone = |sequence, by| (sequence, true, by, true);
        assert_eq!(rows, [gone(1, bob), gone(2, ada), gone(4, root)]);
        // The database itself keeps apart what is deleted and what is not.
        for half in [
            "UPDATE messages SET content = NULL, words = NULL WHERE sequence = 3",
            "UPDATE messages SET deleted_at = now(), deleted_by = author_id WHERE sequence = 3",
            "UPDATE messages SET content = NULL, deleted_at = now(), deleted_by = author_id
             WHERE sequence = 3",
            "UPDATE messages SET content = NULL, words = NULL, deleted_at = now() WHERE sequence = 3",
            "UPDATE messages SET content = NULL, words = NULL, deleted_by = author_id WHERE sequence = 3",
        ] {
            let error = connection.batch(half).expect_err(half);
            assert!(error.to_string().contains("23514"), "{half}: {error}");
        }
        // An app that did not hear that it was sent sends it once more.
        let again = store::send_message(connection, bob, channel, [1; 16], "metin", 8000);
        let again = again.expect("sent before");
        assert_eq!((again.sequence, again.new), (1, false));
        assert_eq!(read(connection, bob, channel).0, [3]);
        assert_eq!(write(connection, bob, channel, 5), 8, "the log goes on");
    });
}

fn emoji(n: usize) -> Emoji {
    Emoji::all().nth(n).expect("one of them")
}

/// The reactions to all messages, as someone sees them.
fn reactions(connection: &mut Connection, user: i64, channel: i64) -> Vec<(i64, Reaction)> {
    store::reactions(connection, user, channel, (0, i64::MAX)).expect("reactions")
}

fn reaction(n: usize, count: u32, mine: bool) -> Reaction {
    let emoji = emoji(n).as_str().to_owned();
    Reaction { emoji, count, mine }
}

/// What the log says of reactions, with the number of each event.
fn changes(connection: &mut Connection, user: i64, channel: i64) -> Vec<(u64, ReactionChanged)> {
    let events = store::events_after(connection, user, channel, 0, 200).expect("events");
    let numbers = events.iter().map(|event| event.sequence);
    assert!(numbers.eq(1..=events.len() as u64), "a gap");
    let change = |event: Event| match event.kind {
        Some(EventKind::ReactionChanged(changed)) => Some((event.sequence, changed)),
        _ => None,
    };
    events.into_iter().filter_map(change).collect()
}

#[test]
fn whoever_may_write_can_react() {
    in_database!("duydas_m_react", |config| {
        let connection = &mut open(config);
        let [ada, bob, dee] = users(
            connection,
            [
                ("ada", MANAGE),
                ("bob", Permissions::empty()),
                ("dee", MANAGE),
            ],
        );
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::add_member(connection, channel, bob).expect("in");
        for id in 1..=3 {
            write(connection, bob, channel, id);
        }
        let changed = |sequence, message, n, count, user: i64, added| {
            let changed = ReactionChanged {
                sequence: message,
                emoji: emoji(n).as_str().to_owned(),
                count,
                user_id: user.cast_unsigned(),
                added,
            };
            (sequence, changed)
        };
        let mut react = |user, message, n, add| {
            let event = manage::react(connection, user, channel, message, emoji(n), add);
            event.map(|event| {
                event.map(|event| match event.kind {
                    Some(EventKind::ReactionChanged(changed)) => (event.sequence, changed),
                    other => panic!("{other:?}"),
                })
            })
        };
        let first = react(ada, 1, 0, true).expect("done");
        assert_eq!(first, Some(changed(4, 1, 0, 1, ada, true)));
        assert_eq!(react(ada, 1, 0, true).expect("done"), None, "it is there");
        assert_eq!(react(bob, 1, 0, false).expect("done"), None, "not theirs");
        let second = react(bob, 1, 0, true).expect("done");
        assert_eq!(second, Some(changed(5, 1, 0, 2, bob, true)));
        assert!(react(bob, 1, 3, true).expect("done").is_some());
        assert!(react(bob, 3, 0, true).expect("done").is_some());
        let back = react(ada, 1, 0, false).expect("done");
        assert_eq!(back, Some(changed(8, 1, 0, 1, ada, false)));
        assert_eq!(react(ada, 1, 0, false).expect("done"), None);
        // Neither who is not in the channel learns anything, nor is there a message 4 or 9.
        for (user, message) in [(dee, 1), (dee, 9), (ada, 4), (ada, 9), (ada, 0)] {
            for add in [true, false] {
                let no = react(user, message, 0, add);
                assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
            }
        }
        let mut of_bob = [reaction(0, 1, true), reaction(3, 1, true)];
        of_bob.sort_by(|a, b| a.emoji.cmp(&b.emoji));
        let [one, two] = of_bob;
        let there = reactions(connection, bob, channel);
        assert_eq!(there, [(1, one), (1, two), (3, reaction(0, 1, true))]);
        let of_ada = reactions(connection, ada, channel);
        assert!(of_ada.iter().all(|(_, reaction)| !reaction.mine));
        let page = store::reactions(connection, ada, channel, (2, 3)).expect("reactions");
        assert_eq!(page, [(3, reaction(0, 1, false))]);
        let no = store::reactions(connection, dee, channel, (0, i64::MAX));
        assert!(matches!(no, Err(StoreError::NotAllowed)), "{no:?}");

        // The log says how it is now, and not how it was.
        let log = changes(connection, ada, channel);
        assert_eq!(log[0], changed(4, 1, 0, 1, ada, false));
        assert_eq!(log[1], changed(5, 1, 0, 1, bob, true));
        assert_eq!(log[4], changed(8, 1, 0, 1, ada, false));

        role::set(connection, "everyone", Permissions::empty()).expect("quiet");
        let no = manage::react(connection, bob, channel, 2, emoji(0), true);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        let back = manage::react(connection, bob, channel, 1, emoji(3), false);
        assert!(back.expect("their own").is_some());

        // They go with the message, and nobody reacts to it any more.
        assert!(
            manage::delete_message(connection, bob, channel, 1)
                .expect("deleted")
                .is_some()
        );
        let there = reactions(connection, bob, channel);
        assert_eq!(there, [(3, reaction(0, 1, true))]);
        let log = changes(connection, ada, channel);
        assert_eq!(log[1], changed(5, 1, 0, 0, bob, false));
        for add in [true, false] {
            let no = manage::react(connection, bob, channel, 1, emoji(0), add);
            assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        }
    });
}

/// Whoever asks for what is so already does not wait for those who write, nor they for them.
#[test]
fn a_reaction_that_is_there_waits_for_nobody() {
    in_database!("duydas_m_again", |config| {
        let connection = &mut open(config);
        let [ada, bob] = users(connection, [("ada", MANAGE), ("bob", Permissions::empty())]);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::add_member(connection, channel, bob).expect("in");
        write(connection, ada, channel, 1);
        // The same in another channel is something else.
        let later = store::create_channel(connection, ada, "yardım").expect("a channel");
        write(connection, ada, later, 2);
        for place in [channel, later] {
            let there = manage::react(connection, ada, place, 1, emoji(0), true);
            assert!(there.expect("done").is_some());
        }
        let mut other = open(config);
        let mut writer = other.begin(Isolation::ReadCommitted).expect("begun");
        let lock = "SELECT 1 FROM channels WHERE id = $1 FOR UPDATE";
        writer.query(lock, &[channel.into()]).expect("locked");
        connection
            .execute("SET lock_timeout = '300ms'", &[])
            .expect("set");
        for (user, add) in [(ada, true), (bob, false)] {
            let same = manage::react(connection, user, channel, 1, emoji(0), add);
            assert_eq!(same.expect("no wait"), None);
        }
        // Anything new has to wait. If it is the same from two devices, only one of them does it.
        thread::scope(|scope| {
            let react = || manage::react(&mut open(config), bob, channel, 1, emoji(0), true);
            let both = [(); 2].map(|()| scope.spawn(react));
            waiting(config, TWO_LOCKED);
            writer.commit().expect("done");
            let both = both.map(|react| react.join().expect("no panic").expect("done"));
            assert_eq!(both.iter().flatten().count(), 1);
        });
        assert_eq!(
            reactions(connection, bob, channel),
            [(1, reaction(0, 2, true))]
        );
    });
}

/// What those who are connected hear last is how it is in the end, whatever came in between.
#[test]
fn reactions_of_many_at_once_are_counted_right() {
    in_database!("duydas_m_counted", |config| {
        let connection = &mut open(config);
        let all = users(
            connection,
            ["ada", "bob", "cem", "dee"].map(|name| (name, MANAGE)),
        );
        let channel = store::create_channel(connection, all[0], "genel").expect("a channel");
        for member in &all[1..] {
            store::add_member(connection, channel, *member).expect("in");
        }
        write(connection, all[0], channel, 1);
        // From two connections for each, so that some find it done already.
        let react = |user: i64| {
            let connection = &mut open(config);
            let mut told = Vec::new();
            for add in [true, false, true, false, true, false, true] {
                for n in 0..2 {
                    let done = manage::react(connection, user, channel, 1, emoji(n), add);
                    told.extend(done.expect("done"));
                }
            }
            told
        };
        let react = &react;
        let mut told: Vec<Event> = thread::scope(|scope| {
            let users = all.iter().chain(&all);
            let threads: Vec<_> = users
                .map(|user| scope.spawn(move || react(*user)))
                .collect();
            let told = threads
                .into_iter()
                .flat_map(|t| t.join().expect("no panic"));
            told.collect()
        });
        told.sort_by_key(|event| event.sequence);
        let there = reactions(connection, all[0], channel);
        let log = changes(connection, all[0], channel);
        assert_eq!(told.len(), log.len());
        for n in 0..2 {
            let is_it = |emoji: &str| emoji == self::emoji(n).as_str();
            let now = there.iter().find(|(_, reaction)| is_it(&reaction.emoji));
            let count = now.map_or(0, |(_, reaction)| reaction.count);
            let last = log.iter().rfind(|(_, changed)| is_it(&changed.emoji));
            assert_eq!(last.expect("one").1.count, count);
            // As one after the other changed it.
            let mut has = BTreeSet::new();
            for event in &told {
                let Some(EventKind::ReactionChanged(changed)) = &event.kind else {
                    panic!("{event:?}");
                };
                if is_it(&changed.emoji) {
                    let is_new = if changed.added {
                        has.insert(changed.user_id)
                    } else {
                        has.remove(&changed.user_id)
                    };
                    assert!(is_new, "{event:?} says nothing new");
                    assert_eq!(changed.count as usize, has.len(), "{event:?}");
                }
            }
            assert_eq!(
                (count, has.len()),
                (4, 4),
                "everyone put it there in the end"
            );
        }
        let sql = "SELECT count(*) FROM reactions";
        let rows = connection.query(sql, &[]).expect("rows");
        let rows: i64 = rows.get(0).expect("a row").get(0).expect("a number");
        let counted: u32 = there.iter().map(|(_, reaction)| reaction.count).sum();
        assert_eq!(rows, i64::from(counted));
    });
}

/// None is left under it.
#[test]
fn nobody_reacts_to_a_message_that_is_being_deleted() {
    in_database!("duydas_m_react_gone", |config| {
        let connection = &mut open(config);
        let [ada, bob] = users(connection, [("ada", MANAGE), ("bob", MANAGE)]);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::add_member(connection, channel, bob).expect("in");
        write(connection, ada, channel, 1);
        let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
        for sql in [
            "UPDATE channels SET last_sequence = 2 WHERE id = $1",
            "UPDATE messages SET content = NULL, words = NULL, deleted_at = now(), deleted_by = author_id
             WHERE channel_id = $1",
            "INSERT INTO events VALUES ($1, 2, 2)",
            "INSERT INTO deletions VALUES ($1, 2, 1)",
        ] {
            other.execute(sql, &[channel.into()]).expect(sql);
        }
        thread::scope(|scope| {
            let react = || manage::react(&mut open(config), bob, channel, 1, emoji(0), true);
            let react = scope.spawn(react);
            waiting(config, LOCKED);
            other.commit().expect("deleted");
            assert_eq!(react.join().expect("no panic").expect("done"), None);
        });
        assert_eq!(reactions(connection, ada, channel), []);
        assert_eq!(changes(connection, ada, channel), []);
        assert_eq!(write(connection, ada, channel, 2), 3);
    });
}

/// Also those who may not write any more, and nobody after they were taken out.
#[test]
fn whoever_is_in_a_channel_can_take_back_what_they_said() {
    in_database!("duydas_m_own", |config| {
        let connection = &mut open(config);
        let [ada, bob] = users(connection, [("ada", MANAGE), ("bob", Permissions::empty())]);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::add_member(connection, channel, bob).expect("in");
        let [first, second] = [1, 2].map(|id| write(connection, bob, channel, id));
        role::set(connection, "everyone", Permissions::empty()).expect("quiet");
        let mut delete = |message| manage::delete_message(connection, bob, channel, message);
        assert_eq!(delete(first).expect("deleted"), Some(3));
        assert!(store::remove_member(connection, channel, bob).expect("out"));
        let no = manage::delete_message(connection, bob, channel, second);
        assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        assert_eq!(read(connection, ada, channel).0, [second]);
    });
}

/// Someone who is being taken out deletes nothing more.
#[test]
fn whoever_leaves_meanwhile_deletes_nothing() {
    in_database!("duydas_m_leaves", |config| {
        let connection = &mut open(config);
        let [ada, bob] = users(connection, [("ada", MANAGE), ("bob", Permissions::empty())]);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::add_member(connection, channel, bob).expect("in");
        write(connection, bob, channel, 1);
        let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
        let out = "DELETE FROM channel_members WHERE user_id = $1";
        other.execute(out, &[bob.into()]).expect("out");
        thread::scope(|scope| {
            let delete = scope.spawn(|| manage::delete_message(&mut open(config), bob, channel, 1));
            waiting(config, LOCKED);
            other.commit().expect("out");
            let no = delete.join().expect("no panic");
            assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        });
        assert_eq!(read(connection, ada, channel).0, [1]);
    });
}

/// The app sends a message once more while it is being written, and someone deletes it at once. Both
/// lock the channel before the message, or each would wait for the other.
#[test]
fn deleting_and_sending_once_more_do_not_wait_for_each_other() {
    in_database!("duydas_m_twice", |config| {
        let connection = &mut open(config);
        let messages = Permissions::MANAGE_MESSAGES;
        let [ada, bob] = users(
            connection,
            [("ada", messages), ("bob", Permissions::empty())],
        );
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        store::add_member(connection, channel, bob).expect("in");
        let mut first = connection.begin(Isolation::ReadCommitted).expect("begun");
        for sql in [
            "SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2 FOR NO KEY UPDATE",
            "UPDATE channels SET last_sequence = 1 WHERE id = $1 AND $2::bigint > 0",
            "INSERT INTO events SELECT $1::bigint, 1, 1 WHERE $2::bigint > 0",
            "INSERT INTO messages (channel_id, sequence, author_id, send_id, created_at, content)
             VALUES ($1, 1, $2, repeat('07', 16)::uuid, now(), 'metin')",
        ] {
            first.query(sql, &[channel.into(), bob.into()]).expect(sql);
        }
        let (busy, third) = (&mut open(config), &mut open(config));
        thread::scope(|scope| {
            // It finds nothing sent before, and then waits for the first.
            let again = scope.spawn(|| {
                store::send_message(&mut open(config), bob, channel, [7; 16], "metin", 8000)
            });
            waiting(config, LOCKED);
            // Someone else writes to the channel meanwhile, so that both wait for it.
            let writes = scope.spawn(|| {
                let mut other = busy.begin(Isolation::ReadCommitted).expect("begun");
                let lock = "SELECT 1 FROM channels WHERE id = $1 FOR UPDATE";
                other.query(lock, &[channel.into()]).expect("locked");
                waiting(config, TWO_LOCKED);
                other.commit().expect("done");
            });
            waiting(config, TWO_LOCKED);
            first.commit().expect("written");
            let deleted = manage::delete_message(third, ada, channel, 1);
            writes.join().expect("no panic");
            let again = again.join().expect("no panic").expect("sent");
            assert_eq!((again.sequence, again.new), (1, false));
            assert_eq!(deleted.expect("deleted"), Some(2));
        });
    });
}

#[test]
fn a_message_that_many_delete_is_deleted_once() {
    in_database!("duydas_m_once", |config| {
        let connection = &mut open(config);
        let [ada] = users(connection, [("ada", MANAGE)]);
        let channel = store::create_channel(connection, ada, "genel").expect("a channel");
        for id in 1..=20 {
            write(connection, ada, channel, id);
        }
        let events: Vec<i64> = thread::scope(|scope| {
            let delete = || {
                let connection = &mut open(config);
                let delete = |message| {
                    let event = manage::delete_message(connection, ada, channel, message);
                    event.expect("deleted")
                };
                (1..=20).filter_map(delete).collect::<Vec<_>>()
            };
            // Someone writes meanwhile, who locks the same channel.
            let write = scope.spawn(|| {
                let connection = &mut open(config);
                for id in 21..=40 {
                    write(connection, ada, channel, id);
                }
            });
            let all = [(); 4].map(|()| scope.spawn(delete));
            write.join().expect("written");
            all.into_iter()
                .flat_map(|one| one.join().expect("deleted"))
                .collect()
        });
        assert_eq!(events.len(), 20);
        let (numbers, log) = read(connection, ada, channel);
        assert_eq!((numbers.len(), log.len()), (20, 60));
    });
}

/// If the database fails at the commit, the gateway has to look: perhaps it went through.
#[test]
fn a_change_of_which_nobody_knows_is_told() {
    in_database!("duydas_m_unknown", |config| {
        let connection = &mut open(config);
        let [ada, bob] = users(connection, [("ada", MANAGE), ("bob", MANAGE)]);
        let channel = create_channel(connection, ada, "Genel").expect("made");
        connection.batch(NO_COMMIT).expect("a trigger");
        let failed = |result: Result<(), ManageError>| {
            assert!(
                matches!(result, Err(ManageError::Database(_))),
                "{result:?}"
            );
        };
        let mut changed = None;
        failed(manage::add_member(connection, ada, channel, "bob", &mut changed).map(drop));
        assert_eq!(changed.take(), Some(bob));
        failed(manage::remove_member(connection, ada, channel, ada, &mut changed).map(drop));
        assert_eq!(changed.take(), Some(ada));
        failed(manage::create_channel(connection, bob, "Bob", &mut changed).map(drop));
        assert_eq!(changed, Some(bob));
    });
}

#[test]
fn nobody_gives_more_than_they_have() {
    in_database!("duydas_m_roles", |config| {
        let connection = &mut open(config);
        let none = Permissions::empty();
        let give = Permissions::MANAGE_ROLES;
        let [root, ada, bob, cem] = users(
            connection,
            [
                ("root", Permissions::ADMINISTRATOR),
                ("ada", give | INVITE),
                ("bob", none),
                ("cem", give | INVITE),
            ],
        );
        let everyone = &roles::list(connection, ada).expect("read")[0];
        assert!(everyone.is_everyone && everyone.users == 4, "{everyone:?}");
        let everyone = everyone.id;
        let mut id = |name: &str| {
            let all = roles::list(connection, root).expect("read");
            let role = all.iter().find(|role| role.name == name);
            role.expect("the role").id
        };
        let (administrators, managers) = (id("root"), id("ada"));

        // Only an administrator makes roles, and none of administrators.
        let make = roles::create;
        let no = make(connection, ada, "Davetçi", INVITE);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        let no = make(
            connection,
            root,
            "Kral",
            INVITE | Permissions::ADMINISTRATOR,
        );
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        let inviters = make(connection, root, "Davetçi", INVITE).expect("made");
        let channels = make(connection, root, "Kanal", MANAGE).expect("made");
        for taken in ["Davetçi", "Everyone"] {
            let no = make(connection, root, taken, none);
            assert!(matches!(no, Err(ManageError::NameTaken)), "{no:?}");
        }
        for (name, permissions) in [(" a", none), ("a", Permissions::SPEAK)] {
            let no = make(connection, root, name, permissions);
            assert!(matches!(no, Err(ManageError::Role(_))), "{no:?}");
        }

        // Whoever gets a role may still do less than the one who gives it, with all that they have.
        assert!(roles::give(connection, ada, inviters, "bob").expect("given"));
        assert!(!roles::give(connection, ada, inviters, "bob").expect("had it"));
        let givers = make(connection, root, "Rolcü", give).expect("made");
        for role in [administrators, managers, channels, givers] {
            let no = roles::give(connection, ada, role, "bob");
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }
        for name in ["root", "cem", "ada"] {
            let no = roles::give(connection, ada, inviters, name);
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }
        for role in [inviters, channels] {
            let no = roles::give(connection, bob, role, "bob");
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }
        let no = roles::give(connection, root, administrators, "ada");
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        let no = roles::give(connection, ada, inviters, "efe");
        assert!(matches!(no, Err(ManageError::NoUser)), "{no:?}");
        let no = roles::give(connection, ada, 99, "bob");
        assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");

        // Whoever may do as much or more keeps what they have, and everyone can lay down their own.
        role::give(connection, "Davetçi", root).expect("given");
        for name in ["ada", "cem"] {
            roles::give(connection, root, inviters, name).expect("given");
        }
        for above in [root, cem] {
            let no = roles::take(connection, ada, inviters, above);
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }
        let no = roles::take(connection, bob, inviters, bob);
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        // To be above someone is not enough: that is not what bob's role is for.
        user(connection, "derya");
        let nothing = make(connection, root, "Boş", none).expect("made");
        let no = roles::give(connection, bob, nothing, "derya");
        assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        assert!(roles::take(connection, ada, inviters, ada).expect("laid down"));
        assert!(roles::take(connection, ada, inviters, bob).expect("taken"));
        assert!(!roles::take(connection, ada, inviters, bob).expect("had it not"));
        let have = names(roles::members(connection, ada, inviters));
        assert_eq!(have, ["cem", "root"]);
        for no in [
            roles::members(connection, bob, inviters).map(drop),
            roles::list(connection, bob).map(drop),
            roles::change(connection, ada, inviters, "Davetçi", none),
            roles::remove(connection, ada, inviters),
            // Not even an administrator, as others could not undo it.
            roles::change(connection, root, administrators, "root", none),
            roles::change(connection, root, inviters, "a", Permissions::ADMINISTRATOR),
            roles::remove(connection, root, administrators),
            roles::take(connection, root, administrators, root).map(drop),
        ] {
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }

        // That of everyone has other permissions if an administrator says so, and nothing else.
        for no in [
            roles::members(connection, ada, everyone).map(drop),
            roles::give(connection, ada, everyone, "bob").map(drop),
            roles::take(connection, ada, everyone, bob).map(drop),
            roles::remove(connection, root, everyone),
            roles::change(connection, root, everyone, "herkes", none),
        ] {
            let is_everyones = matches!(no, Err(ManageError::Role(RoleError::Everyone)));
            assert!(is_everyones, "{no:?}");
        }
        roles::change(connection, root, everyone, "everyone", none).expect("changed");
        let bobs = manage::me(connection, bob).expect("read").permissions;
        assert_eq!(bobs, none);

        for taken in ["Kanal", "Everyone"] {
            let no = roles::change(connection, root, inviters, taken, INVITE);
            assert!(matches!(no, Err(ManageError::NameTaken)), "{no:?}");
        }
        for name in ["", " a"] {
            let no = roles::change(connection, root, inviters, name, INVITE);
            assert!(matches!(no, Err(ManageError::Role(_))), "{no:?}");
        }
        roles::change(connection, root, inviters, "Kapıcı", MANAGE).expect("changed");
        let all = roles::list(connection, cem).expect("read");
        let changed = all.iter().find(|role| role.id == inviters);
        assert_eq!(
            changed,
            Some(&roles::Role {
                id: inviters,
                name: "Kapıcı".to_owned(),
                permissions: MANAGE,
                is_everyone: false,
                users: 2,
            })
        );
        roles::remove(connection, root, inviters).expect("removed");
        let no = roles::remove(connection, root, inviters);
        assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        let no = roles::change(connection, root, inviters, "Kapıcı", none);
        assert!(matches!(no, Err(ManageError::NotThere)), "{no:?}");
        let cems = manage::me(connection, cem).expect("read").permissions;
        assert_eq!(cems, give | INVITE, "what it allowed is gone");

        let there = roles::list(connection, root).expect("read").len() as i64;
        for n in there..MOST_ROLES {
            make(connection, root, &format!("rol {n}"), none).expect("made");
        }
        let no = make(connection, root, "bir daha", none);
        assert!(matches!(no, Err(ManageError::TooMany)), "{no:?}");
    });
}

/// What was looked at holds until it is done: a role that is being made stronger is not given by
/// someone who may not give it any more.
#[test]
fn roles_change_one_after_another() {
    in_database!("duydas_m_order", |config| {
        let connection = &mut open(config);
        let [ada, _] = users(
            connection,
            [
                ("ada", Permissions::MANAGE_ROLES | INVITE),
                ("bob", Permissions::empty()),
            ],
        );
        role::create(connection, "rol", INVITE).expect("made");
        let all = roles::list(connection, ada).expect("read");
        let role = all.iter().find(|role| role.name == "rol").expect("it").id;
        let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
        let lock = "SELECT 1 FROM roles WHERE is_everyone FOR UPDATE";
        other.query(lock, &[]).expect("locked");
        let stronger = "UPDATE roles SET permissions = $2 WHERE id = $1";
        let values = [role.into(), MANAGE.bits().cast_signed().into()];
        other.execute(stronger, &values).expect("changed");
        thread::scope(|scope| {
            let given = scope.spawn(|| roles::give(&mut open(config), ada, role, "bob"));
            waiting(config, LOCKED);
            other.commit().expect("done");
            let no = given.join().expect("no panic");
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        });
    });
}

/// While others change roles, each request waits, and then goes by what is there. Those who may not
/// ask do not wait, so they do not hold up anyone either.
#[test]
fn each_change_of_roles_waits_for_the_one_before() {
    in_database!("duydas_m_wait", |config| {
        let connection = &mut open(config);
        let [root, ada, bob] = users(
            connection,
            [
                ("root", Permissions::ADMINISTRATOR),
                ("ada", Permissions::ADMINISTRATOR),
                ("bob", Permissions::empty()),
            ],
        );
        let role = roles::create(connection, root, "rol", INVITE).expect("made");
        roles::give(connection, root, role, "bob").expect("given");
        type Late = fn(&mut Connection, i64, i64, i64) -> Result<(), ManageError>;
        let late: [Late; 5] = [
            |database, user, _, _| roles::create(database, user, "a", INVITE).map(drop),
            |database, user, role, _| roles::change(database, user, role, "a", INVITE),
            |database, user, role, _| roles::remove(database, user, role),
            |database, user, role, _| roles::give(database, user, role, "bob").map(drop),
            |database, user, role, bob| roles::take(database, user, role, bob).map(drop),
        ];
        let before = roles::list(connection, root).expect("read");
        for late in late {
            role::give(connection, "ada", ada).expect("given");
            let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
            let lock = "SELECT 1 FROM roles WHERE is_everyone FOR UPDATE";
            other.query(lock, &[]).expect("locked");
            let out = "DELETE FROM user_roles WHERE user_id = $1";
            other.execute(out, &[ada.into()]).expect("taken");
            thread::scope(|scope| {
                let asked = scope.spawn(move || late(&mut open(config), ada, role, bob));
                waiting(config, LOCKED);
                let database = &mut open(config);
                let short = "SET lock_timeout = '1s'";
                database.batch(short).expect("set");
                let at_once = late(database, bob, role, bob);
                other.commit().expect("done");
                for no in [at_once, asked.join().expect("no panic")] {
                    assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
                }
            });
        }
        role::give(connection, "ada", ada).expect("given");
        assert_eq!(roles::list(connection, root).expect("read"), before);
    });
}

/// The operator's commands do not wait for the app's, nor the other way around, but for the same
/// role or the same name.
#[test]
fn the_operator_may_change_roles_at_the_same_time() {
    in_database!("duydas_m_both", |config| {
        let connection = &mut open(config);
        let [root, bob] = users(
            connection,
            [
                ("root", Permissions::ADMINISTRATOR),
                ("bob", Permissions::empty()),
            ],
        );
        let role = roles::create(connection, root, "rol", INVITE).expect("made");
        type Ask = fn(&mut Connection, i64, i64, i64) -> Result<(), ManageError>;
        let mut meanwhile = |sql: &'static str, ask: Ask| {
            let mut other = connection.begin(Isolation::ReadCommitted).expect("begun");
            other.batch(sql).expect("done");
            thread::scope(|scope| {
                let asked = scope.spawn(move || ask(&mut open(config), root, role, bob));
                waiting(config, LOCKED);
                other.commit().expect("done");
                asked.join().expect("no panic")
            })
        };
        let new = "INSERT INTO roles (name, permissions) VALUES ('a', 0)";
        let made = meanwhile(new, |database, root, _, _| {
            roles::create(database, root, "a", INVITE).map(drop)
        });
        assert!(matches!(made, Err(ManageError::NameTaken)), "{made:?}");
        let new = "INSERT INTO roles (name, permissions) VALUES ('b', 0)";
        let renamed = meanwhile(new, |database, root, role, _| {
            roles::change(database, root, role, "b", INVITE)
        });
        assert!(
            matches!(renamed, Err(ManageError::NameTaken)),
            "{renamed:?}"
        );
        let stronger = "UPDATE roles SET permissions = -9223372036854775808 WHERE name = 'rol'";
        let given = meanwhile(stronger, |database, root, role, _| {
            roles::give(database, root, role, "bob").map(drop)
        });
        assert!(matches!(given, Err(ManageError::NoRole)), "{given:?}");
        let gone = "DELETE FROM roles WHERE name = 'rol'";
        let given = meanwhile(gone, |database, root, role, _| {
            roles::give(database, root, role, "bob").map(drop)
        });
        assert!(matches!(given, Err(ManageError::NotThere)), "{given:?}");
    });
}

#[test]
fn a_role_that_only_a_newer_server_knows_stays_as_it_is() {
    in_database!("duydas_m_newer", |config| {
        let connection = &mut open(config);
        let [root, ada, bob] = users(
            connection,
            [
                ("root", Permissions::ADMINISTRATOR),
                ("ada", Permissions::MANAGE_ROLES | INVITE),
                ("bob", Permissions::empty()),
            ],
        );
        let role = roles::create(connection, root, "yeni", INVITE).expect("made");
        roles::give(connection, root, role, "bob").expect("given");
        let newer = "UPDATE roles SET permissions = 1099511627776 WHERE name = 'yeni'";
        assert_eq!(connection.execute(newer, &[]).expect("changed"), 1);
        for no in [
            roles::give(connection, ada, role, "bob").map(drop),
            roles::give(connection, root, role, "ada").map(drop),
            roles::take(connection, root, role, bob).map(drop),
            roles::change(connection, root, role, "eski", INVITE),
            roles::remove(connection, root, role),
        ] {
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }
        let have = names(roles::members(connection, root, role));
        assert_eq!(have, ["bob"]);
    });
}

/// Neither is above the other, but the roles that are not for administrators are for both.
#[test]
fn two_administrators_can_only_change_what_is_for_all() {
    in_database!("duydas_m_equals", |config| {
        let connection = &mut open(config);
        let all = Permissions::ADMINISTRATOR;
        let [ada, bob] = users(connection, [("ada", all), ("bob", all)]);
        let channel = create_channel(connection, ada, "Genel").expect("made");
        add_member(connection, ada, channel, "bob").expect("added");
        let role = roles::create(connection, ada, "rol", INVITE).expect("made");
        role::give(connection, "rol", bob).expect("given");
        let (invite, _) = manage::create_invite(connection, bob, 1, 1, &[]).expect("made");
        for no in [
            roles::take(connection, ada, role, bob).map(drop),
            remove_member(connection, ada, channel, bob).map(drop),
        ] {
            assert!(matches!(no, Err(ManageError::NoRole)), "{no:?}");
        }
        roles::remove(connection, ada, role).expect("removed");
        manage::remove_invite(connection, ada, invite).expect("taken back");
    });
}
