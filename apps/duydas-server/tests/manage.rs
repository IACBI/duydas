//! Running the server from the app, against a real PostgreSQL (ADR 0087), as in `store.rs`.

mod common;

use std::thread;

use common::{NO_COMMIT, in_database, open, waiting};
use duydas_core::permissions::Permissions;
use duydas_postgres::{Connection, Isolation};
use duydas_server::account::{self, AccountError};
use duydas_server::invite::{self, InviteError};
use duydas_server::manage::{
    self, MOST_CHANNELS, MOST_IN_INVITE, MOST_INVITES, MOST_MADE, ManageError, Me,
};
use duydas_server::password::Stored;
use duydas_server::{role, store};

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
            permissions: Permissions::SEND_MESSAGES | permissions,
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
        add_member(connection, ada, channel, "cem").expect("added");
        assert!(!remove_member(connection, cem, channel, bob).expect("was out"));
        assert!(remove_member(connection, cem, channel, ada).expect("removed"));
        assert_eq!(names(manage::members(connection, cem, channel)), ["cem"]);
        assert_eq!(noted(connection), [ada, cem]);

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
        let [ada, bob] = users(connection, [("ada", MANAGE), ("bob", INVITE)]);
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

/// While someone is being taken out of a channel, what they do there waits, and then is not done.
#[test]
fn whoever_is_being_taken_out_changes_nothing_more() {
    in_database!("duydas_m_late", |config| {
        let connection = &mut open(config);
        let all = Permissions::ADMINISTRATOR;
        let [ada, bob, _] = users(connection, [("ada", all), ("bob", all), ("cem", all)]);
        let channel = create_channel(connection, ada, "Genel").expect("made");
        add_member(connection, ada, channel, "bob").expect("added");
        let (_, code) = manage::create_invite(connection, ada, 1, 1, &[channel]).expect("made");
        type Late = fn(&mut Connection, i64, i64, i64) -> Result<(), ManageError>;
        let late: [Late; 2] = [
            |database, ada, _, channel| add_member(database, ada, channel, "cem").map(drop),
            // The two take each other out.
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
