//! The requests over HTTPS over real sockets, against a real PostgreSQL (ADR 0071), as in
//! `store.rs`.

mod common;

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::codes::code;
use common::wire::{Browser, Reply, Running, Status, Wire, hear_after_the_end};
use common::{NO_COMMIT, PATIENCE, in_database, open, reply, waiting};
use duydas_core::permissions::Permissions;
use duydas_net::tls::{ClientConfig, ServerConfig};
use duydas_postgres::{Config, Isolation};
use duydas_proto::requests::{
    Act, Authenticator, Bans, ChangePassword, Channel, ChannelId, Channels, ConfirmAuthenticator,
    Invites, MadeInvite, Me, Members, Messages, NewAuthenticator, NewChannel, NewFile, NewInvite,
    NewMember, NewRole, Reaction, Record, RecoveryCodes, Refresh, RemoveAuthenticator, Role, Roles,
    SignIn, SignUp, Tokens, Upload,
};
use duydas_proto::v1::{
    ClientFrameKind, Error, ErrorCode, EventKind, Hello, ReactionChanged, ServerFrameKind,
};
use duydas_proto::{Message, close};
use duydas_server::account;
use duydas_server::file::Room;
use duydas_server::invite;
use duydas_server::password::Stored;
use duydas_server::serve::{GATEWAY, News, Rules};
use duydas_server::store::Draft;
use duydas_server::{manage, role, store};
use duydas_sys::crypto::issue::{Request, issue};

const ROOM: Room = Room {
    longest: 1 << 20,
    all: 3 << 20,
};
const OPEN: Rules = Rules {
    sign_up: true,
    behind_proxy: false,
    connections: None,
    room: ROOM,
};
const PROTOBUF: (&str, &str) = ("Content-Type", "application/x-protobuf");
const FIRST: &str = "bir uzun parola, evet";
const SECOND: &str = "başka bir uzun parola";

/// Sends a message, and gives the answer to it.
fn post(browser: &mut Browser, path: &str, token: Option<&str>, body: &impl Message) -> Reply {
    let bearer = token.map(|token| format!("Bearer {token}"));
    let mut fields = vec![PROTOBUF];
    fields.extend(bearer.iter().map(|value| ("Authorization", &**value)));
    browser.say("POST", path, &fields, &body.encode());
    browser.hear().expect("an answer")
}

/// With an empty message.
fn put(browser: &mut Browser, path: &str, token: &str) -> Reply {
    let bearer = format!("Bearer {token}");
    browser.say("PUT", path, &[PROTOBUF, ("Authorization", &bearer)], b"");
    browser.hear().expect("an answer")
}

fn ask(browser: &mut Browser, method: &str, path: &str, token: &str) -> Reply {
    let bearer = format!("Bearer {token}");
    browser.say(method, path, &[("Authorization", &bearer)], b"");
    browser.hear().expect("an answer")
}

#[test]
fn roles_are_given_over_https() {
    in_database!("duydas_w_roles", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let ada = tokens(&sign_up(browser, "ada")).access_token;
        let bob = tokens(&sign_up(browser, "bob")).access_token;
        let (ada_id, bob_id) = (user_of(config, "ada"), user_of(config, "bob"));
        let database = &mut open(config);
        role::create(database, "yönetici", Permissions::ADMINISTRATOR).expect("a role");
        role::give(database, "yönetici", ada_id).expect("given");

        let new = |permissions: Permissions| NewRole {
            name: "Kapıcı".to_owned(),
            permissions: permissions.bits(),
        };
        let invite = Permissions::CREATE_INVITES;
        let made = post(browser, "/v1/roles", Some(&ada), &new(invite));
        assert_eq!(made.status, 200);
        let made = Role::decode(&made.body).expect("a role");
        assert_eq!((&*made.name, made.permissions), ("Kapıcı", invite.bits()));
        let again = post(browser, "/v1/roles", Some(&ada), &new(invite));
        refused(&again, 409, ErrorCode::NAME_TAKEN);
        let no = post(browser, "/v1/roles", Some(&bob), &new(invite));
        refused(&no, 403, ErrorCode::NOT_ALLOWED);
        refused(
            &ask(browser, "GET", "/v1/roles", &bob),
            403,
            ErrorCode::NOT_ALLOWED,
        );

        let path = format!("/v1/roles/{}", made.id);
        let members = format!("{path}/members");
        let member = |name: &str| NewMember {
            name: name.to_owned(),
        };
        let given = post(browser, &members, Some(&ada), &member("bob"));
        assert_eq!((given.status, given.body.len()), (204, 0));
        let wrong = post(browser, &members, Some(&ada), &member("Bob!"));
        refused(&wrong, 400, ErrorCode::INVALID);
        let nobody = post(browser, &members, Some(&ada), &member("cem"));
        refused(&nobody, 404, ErrorCode::NO_SUCH_USER);
        let list = ask(browser, "GET", &members, &ada);
        let list = Members::decode(&list.body).expect("a list").members;
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].user_id, &*list[0].name),
            (bob_id.cast_unsigned(), "bob")
        );
        let me = Me::decode(&ask(browser, "GET", "/v1/me", &bob).body).expect("me");
        let may = invite | common::AT_FIRST;
        assert_eq!(me.permissions, may.bits());

        let bearer = format!("Bearer {ada}");
        let mut put = |permissions: Permissions| {
            let fields = [PROTOBUF, ("Authorization", &*bearer)];
            browser.say("PUT", &path, &fields, &new(permissions).encode());
            browser.hear().expect("an answer")
        };
        assert_eq!(put(Permissions::MANAGE_CHANNELS).status, 204);
        refused(&put(Permissions::VIEW_CHANNEL), 400, ErrorCode::INVALID);
        refused(
            &put(Permissions::ADMINISTRATOR),
            403,
            ErrorCode::NOT_ALLOWED,
        );
        let list = ask(browser, "GET", "/v1/roles", &ada);
        let list = Roles::decode(&list.body).expect("a list").roles;
        let of = |role: &Role| (role.is_everyone, role.users, role.permissions);
        assert_eq!(
            list.iter().map(of).collect::<Vec<_>>(),
            [
                (true, 2, common::AT_FIRST.bits()),
                (false, 1, Permissions::ADMINISTRATOR.bits()),
                (false, 1, Permissions::MANAGE_CHANNELS.bits()),
            ]
        );
        let bobs = format!("{members}/{bob_id}");
        assert_eq!(ask(browser, "DELETE", &bobs, &ada).status, 204);
        let list = ask(browser, "GET", &members, &ada);
        assert_eq!(Members::decode(&list.body).expect("a list").members, []);
        assert_eq!(ask(browser, "DELETE", &path, &ada).status, 204);
        refused(
            &ask(browser, "DELETE", &path, &ada),
            404,
            ErrorCode::NOT_ALLOWED,
        );
        let other = ask(browser, "GET", &path, &ada);
        assert_eq!(
            (other.status, other.field("allow")),
            (405, Some("PUT, DELETE"))
        );
    });
}

fn sign_up(browser: &mut Browser, name: &str) -> Reply {
    sign_up_with(browser, name, "")
}

fn sign_up_with(browser: &mut Browser, name: &str, invite: &str) -> Reply {
    let body = SignUp {
        name: name.to_owned(),
        password: FIRST.to_owned(),
        device: "Masaüstü".to_owned(),
        invite: invite.to_owned(),
    };
    post(browser, "/v1/accounts", None, &body)
}

fn sign_in(browser: &mut Browser, name: &str, password: &str) -> Reply {
    let body = SignIn {
        name: name.to_owned(),
        password: password.to_owned(),
        device: "Dizüstü".to_owned(),
        code: String::new(),
    };
    post(browser, "/v1/sessions", None, &body)
}

fn refresh(browser: &mut Browser, token: &str, attempt: u8) -> Reply {
    let body = Refresh {
        refresh_token: token.to_owned(),
        attempt: vec![attempt; 16],
    };
    post(browser, "/v1/sessions/refresh", None, &body)
}

fn change(browser: &mut Browser, token: &str, old: &str, new: &str) -> Reply {
    let body = ChangePassword {
        old_password: old.to_owned(),
        new_password: new.to_owned(),
        device: "Masaüstü".to_owned(),
        code: String::new(),
    };
    post(browser, "/v1/password", Some(token), &body)
}

fn tokens(reply: &Reply) -> Tokens {
    assert_eq!(reply.status, 200);
    assert_eq!(reply.field("content-type"), Some(PROTOBUF.1));
    assert_eq!(reply.field("cache-control"), Some("no-store"));
    let tokens = Tokens::decode(&reply.body).expect("tokens");
    assert_eq!(tokens.access_for_ms, 15 * 60 * 1000);
    tokens
}

fn refused(reply: &Reply, status: u16, code: ErrorCode) -> Error {
    let error = Error::decode(&reply.body).expect("an error");
    assert_eq!((reply.status, error.code), (status, code));
    assert_eq!(reply.field("cache-control"), Some("no-store"));
    let bearer = (status == 401).then_some("Bearer");
    assert_eq!(reply.field("www-authenticate"), bearer);
    let wait = error.retry_after_ms.map(|ms| ms.div_ceil(1000).to_string());
    assert_eq!(reply.field("retry-after"), wait.as_deref());
    error
}

/// Someone who is connected to the gateway.
fn connect(server: &Running, token: &str) -> Wire {
    let mut wire = Wire::open(server.address, None, GATEWAY, Some(token)).expect("let in");
    let hello = Hello {
        newest_version: 1,
        oldest_version: 1,
        client_version: "test".to_owned(),
        ..Hello::default()
    };
    wire.send(ClientFrameKind::Hello(hello)).expect("sent");
    assert!(matches!(wire.next(), Ok(ServerFrameKind::Ready(_))));
    wire
}

fn user_of(config: &Config, name: &str) -> i64 {
    let found = account::password_of(&mut open(config), name).expect("read");
    found.expect("a user").0
}

/// The list of them is 2 MB long.
fn many_channels(config: &Config) {
    let sql = "INSERT INTO channels (name) SELECT repeat('x', 1000) FROM generate_series(1, 2000);
         INSERT INTO channel_members SELECT channels.id, users.id FROM channels, users";
    open(config).batch(sql).expect("channels");
}

/// Strangers fill the server. Whoever is signed in stays, and others can still sign in.
#[test]
fn strangers_do_not_keep_anyone_out() {
    in_database!("duydas_w_strangers", |config| {
        let rules = Rules {
            // All from one address here.
            behind_proxy: true,
            connections: Some(40),
            ..OPEN
        };
        let server = Running::with(config, None, rules);
        let mine = sessions_of(&server, "ada", 2);
        let mut wire = connect(&server, &mine[0].access_token);
        let mut strangers = Vec::new();
        for _ in 0..4 {
            strangers.extend((0..50).map(|_| TcpStream::connect(server.address).expect("taken")));
            let browser = &mut Browser::new(server.address);
            tokens(&sign_in(browser, "ada", FIRST));
        }
        drop(connect(&server, &mine[1].access_token));
        // And the first one still gets what is new.
        let ada = user_of(config, "ada");
        store::create_channel(&mut open(config), ada, "genel").expect("a channel");
        server.tell(News::changed(ada));
        assert!(matches!(wire.next(), Ok(ServerFrameKind::Resync(_))));
    });
}

/// Nearly all connections are of people who are signed in, and the others can still come.
#[test]
fn a_full_house_still_lets_people_in() {
    in_database!("duydas_w_full", |config| {
        let rules = Rules {
            behind_proxy: true,
            connections: Some(24),
            ..OPEN
        };
        let server = Running::with(config, None, rules);
        // No user may sign in more often at once.
        let names = ["ada", "bora", "can"];
        let all = names.map(|name| sessions_of(&server, name, 7));
        let mut wires = Vec::new();
        for tokens in all.iter().flatten() {
            // Strangers as well, who never leave by themselves.
            let stranger = TcpStream::connect(server.address).expect("taken");
            wires.push((connect(&server, &tokens.access_token), stranger));
        }
        for _ in 0..5 {
            wires[0].1 = TcpStream::connect(server.address).expect("taken");
            let browser = &mut Browser::new(server.address);
            let channels = ask(browser, "GET", "/v1/channels", &all[0][0].access_token);
            assert_eq!(channels.status, 200);
        }
        // Nobody had to go for it who is signed in.
        for name in names {
            let user = user_of(config, name);
            store::create_channel(&mut open(config), user, "genel").expect("a channel");
            server.tell(News::changed(user));
        }
        for (wire, _) in &mut wires {
            assert!(matches!(wire.next(), Ok(ServerFrameKind::Resync(_))));
        }
    });
}

/// The last place is taken by someone who says nothing, in the moment when a request is done. That
/// one still gets its answer, and then there is a place again.
#[test]
fn a_place_is_free_once_a_request_is_done() {
    in_database!("duydas_w_last", |config| {
        let rules = Rules {
            behind_proxy: true,
            connections: Some(16),
            ..OPEN
        };
        let server = Running::with(config, None, rules);
        let mine = sessions_of(&server, "ada", 7);
        let others = sessions_of(&server, "bora", 7);
        let all = mine.iter().chain(&others);
        let _wires: Vec<_> = all.map(|t| connect(&server, &t.access_token)).collect();
        let token = &mine[0].access_token;
        for _ in 0..30 {
            let connection = &mut open(config);
            let mut held = connection.begin(Isolation::ReadCommitted).expect("begun");
            held.batch("LOCK TABLE channels").expect("locked");
            let bearer = format!("Bearer {token}");
            let mut new = Browser::new(server.address);
            let fields = [("Authorization", &*bearer)];
            new.say("GET", "/v1/channels", &fields, b"");
            // It is being done when the last one comes, and not still on its way.
            waiting(
                config,
                "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            );
            let _silent = TcpStream::connect(server.address).expect("taken");
            held.rollback().expect("the end");
            assert_eq!(new.hear().expect("an answer").status, 200);
            let begun = Instant::now();
            // The server closes it, and then the client does.
            assert!(new.hear().is_none());
            drop(new);
            let channels = ask(
                &mut Browser::new(server.address),
                "GET",
                "/v1/channels",
                token,
            );
            assert_eq!(channels.status, 200);
            assert!(begun.elapsed() < Duration::from_secs(5));
        }
    });
}

/// So many sessions of a new user, so that none asks too often.
fn sessions_of(server: &Running, name: &str, many: usize) -> Vec<Tokens> {
    let browser = &mut Browser::new(server.address);
    let first = tokens(&sign_up(browser, name));
    let more = (1..many).map(|_| tokens(&sign_in(browser, name, FIRST)));
    [first].into_iter().chain(more).collect()
}

/// Asks for the list of channels several times, and takes only the first bytes of the answers. The
/// system takes some megabytes for a client that does not read (2.7 on Linux), but not all of
/// these, so one waits in the server.
fn ask_and_do_not_read(server: &Running, token: &str) -> TcpStream {
    let request =
        format!("GET /v1/channels HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\n\r\n");
    let mut socket = TcpStream::connect(server.address).expect("a connection");
    socket
        .write_all(request.repeat(5).as_bytes())
        .expect("sent");
    let mut begin = [0; 15];
    socket.read_exact(&mut begin).expect("an answer");
    assert_eq!(&begin, b"HTTP/1.1 200 OK");
    socket
}

/// Waits until this address gets this answer.
fn until(server: &Running, token: &str, status: u16) {
    let (browser, begun) = (&mut Browser::new(server.address), Instant::now());
    while ask(browser, "GET", "/v1/channels/1/messages", token).status != status {
        assert!(begun.elapsed() < PATIENCE, "no {status}");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn someone_signs_up_reads_and_signs_out() {
    in_database!("duydas_w_all", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let first = tokens(&sign_up(browser, "ada"));
        refused(&sign_up(browser, "ada"), 409, ErrorCode::NAME_TAKEN);
        let ada = user_of(config, "ada");

        let database = &mut open(config);
        let genel = store::create_channel(database, ada, "genel").expect("a channel");
        let other = store::create_channel(database, ada, "日本語").expect("a channel");
        for n in 0..120_u8 {
            let reply_to = (n > 0).then_some(i64::from(n));
            reply(
                database,
                ada,
                genel,
                [n; 16],
                &format!("{n}"),
                reply_to,
                100,
            )
            .expect("sent");
        }
        let channels = ask(browser, "GET", "/v1/channels", &first.access_token);
        let channels = Channels::decode(&channels.body).expect("channels").channels;
        let channels: Vec<_> = channels.iter().map(|c| (c.id, &*c.name)).collect();
        let ids = [genel.cast_unsigned(), other.cast_unsigned()];
        assert_eq!(channels, [(ids[0], "genel"), (ids[1], "日本語")]);

        let mut page = |channel: i64, query: &str| {
            let path = format!("/v1/channels/{channel}/messages{query}");
            ask(browser, "GET", &path, &first.access_token)
        };
        let numbers = |reply: &Reply| -> Vec<u64> {
            assert_eq!(reply.status, 200);
            let page = Messages::decode(&reply.body).expect("messages");
            let last = page.messages.last().map_or(1, |message| message.sequence);
            assert_eq!(page.more, last > 1);
            let page = page.messages;
            for message in &page {
                assert_eq!(message.content, (message.sequence - 1).to_string());
                assert_eq!(message.send_id, vec![message.sequence as u8 - 1; 16]);
                assert_eq!(message.author_id, ada.cast_unsigned());
                assert_eq!(message.author_name, "ada");
                assert_eq!(message.reply_to, message.sequence - 1);
                assert!(message.created_at_ms > 1_700_000_000_000);
            }
            page.iter().map(|message| message.sequence).collect()
        };
        let down = |from: u64, to: u64| (to..=from).rev().collect::<Vec<_>>();
        assert_eq!(numbers(&page(genel, "")), down(120, 71));
        assert_eq!(numbers(&page(genel, "?before=71&limit=30")), down(70, 41));
        assert_eq!(numbers(&page(genel, "?limit=1000&later=x")), down(120, 21));
        assert_eq!(numbers(&page(genel, "?before=3&limit=0")), [2]);
        assert_eq!(numbers(&page(genel, "?before=1")), []);
        assert_eq!(numbers(&page(other, "")), []);
        refused(&page(999, ""), 404, ErrorCode::NOT_ALLOWED);
        refused(&page(genel, "?before=-1"), 400, ErrorCode::INVALID);

        // The live connection ends with the session, and nothing takes the token any more.
        let mut wire = connect(&server, &first.access_token);
        let browser = &mut Browser::new(server.address);
        let gone = ask(
            browser,
            "DELETE",
            "/v1/sessions/current",
            &first.access_token,
        );
        assert_eq!((gone.status, gone.body.len()), (204, 0));
        assert_eq!(wire.closed(), Some(close::UNAUTHORIZED));
        let again = ask(browser, "GET", "/v1/channels", &first.access_token);
        refused(&again, 401, ErrorCode::UNAUTHORIZED);
        refused(
            &refresh(browser, &first.refresh_token, 1),
            401,
            ErrorCode::UNAUTHORIZED,
        );
        assert_eq!(
            tokens(&sign_in(browser, "ada", FIRST)).access_token.len(),
            105
        );
    });
}

#[test]
fn tokens_and_passwords_are_changed() {
    in_database!("duydas_w_change", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let first = tokens(&sign_up(browser, "ada"));
        // Asked twice, as if the answer had been lost.
        let second = tokens(&refresh(browser, &first.refresh_token, 1));
        assert_eq!(tokens(&refresh(browser, &first.refresh_token, 1)), second);
        let old = ask(browser, "GET", "/v1/channels", &first.access_token);
        refused(&old, 401, ErrorCode::UNAUTHORIZED);
        // Someone else had the first one.
        let mut wire = connect(&server, &second.access_token);
        let stolen = refresh(browser, &first.refresh_token, 2);
        refused(&stolen, 401, ErrorCode::UNAUTHORIZED);
        assert_eq!(wire.closed(), Some(close::UNAUTHORIZED));

        let here = tokens(&sign_in(browser, "ada", FIRST));
        let there = tokens(&sign_in(browser, "ada", FIRST));
        let mut wires = [&here, &there].map(|t| connect(&server, &t.access_token));
        // The token is good, so this does not say that it is not.
        let wrong = change(browser, &here.access_token, SECOND, FIRST);
        refused(&wrong, 403, ErrorCode::NOT_ALLOWED);
        let short = change(browser, &here.access_token, FIRST, "kısa");
        refused(&short, 400, ErrorCode::INVALID);
        let new = tokens(&change(browser, &here.access_token, FIRST, SECOND));
        for wire in &mut wires {
            assert_eq!(wire.closed(), Some(close::UNAUTHORIZED));
        }
        connect(&server, &new.access_token);
        let old = sign_in(browser, "ada", FIRST);
        refused(&old, 401, ErrorCode::UNAUTHORIZED);
        tokens(&sign_in(browser, "ada", SECOND));
    });
}

/// Whether everyone may sign up or not, an invite has to hold and brings its channels.
#[test]
fn an_invite_lets_someone_sign_up() {
    in_database!("duydas_w_invite", |config| {
        let connection = &mut open(config);
        let password = Stored::new("nobody signs in with it".to_owned());
        let ada = account::create(connection, "ada", &password).expect("a user");
        let channel = store::create_channel(connection, ada, "Genel sohbet").expect("a channel");
        for (sign_up, name) in [(false, "bob"), (true, "cem")] {
            let rules = Rules {
                sign_up,
                ..Rules::default()
            };
            let server = Running::with(config, None, rules);
            let browser = &mut Browser::new(server.address);
            let code = invite::create(connection, 1, 1, &[channel]).expect("an invite");
            let text = code.text();
            if !sign_up {
                let without = sign_up_with(browser, name, " ");
                refused(&without, 403, ErrorCode::NOT_ALLOWED);
            }
            for wrong in [
                "duydas_i_0",
                &text.replace("_i_", "_r_"),
                &format!("{text}0"),
            ] {
                let reply = sign_up_with(browser, name, wrong);
                refused(&reply, 403, ErrorCode::INVITE_NOT_VALID);
            }
            let other = format!("duydas_i_{}", "0".repeat(32));
            let reply = sign_up_with(browser, name, &other);
            refused(&reply, 403, ErrorCode::INVITE_NOT_VALID);
            let taken = sign_up_with(browser, "ada", &text);
            refused(&taken, 409, ErrorCode::NAME_TAKEN);

            let tokens = tokens(&sign_up_with(browser, name, &format!(" {text}\n")));
            let bearer = format!("Bearer {}", tokens.access_token);
            browser.say("GET", "/v1/channels", &[("Authorization", &bearer)], b"");
            let reply = browser.hear().expect("an answer");
            let channels = Channels::decode(&reply.body).expect("channels");
            let names: Vec<_> = channels.channels.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, ["Genel sohbet"]);
            let again = sign_up_with(browser, "derya", &text);
            refused(&again, 403, ErrorCode::INVITE_NOT_VALID);
        }
        assert_eq!(
            account::user_names(connection).expect("read"),
            ["ada", "bob", "cem"]
        );
    });
}

/// All of them find that it holds, and then their passwords are hashed one after another.
#[test]
fn the_last_use_of_an_invite_is_for_one() {
    in_database!("duydas_w_last", |config| {
        let server = Running::with(config, None, Rules::default());
        let code = invite::create(&mut open(config), 1, 1, &[]).expect("an invite");
        let text = &code.text();
        let replies: Vec<Reply> = thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|n| {
                    let address = server.address;
                    scope.spawn(move || {
                        sign_up_with(&mut Browser::new(address), &format!("user{n}"), text)
                    })
                })
                .collect();
            let replies = threads.into_iter().map(|t| t.join().expect("a thread"));
            replies.collect()
        });
        let (made, late): (Vec<_>, Vec<_>) = replies.iter().partition(|r| r.status == 200);
        assert_eq!(made.len(), 1);
        for reply in late {
            refused(reply, 403, ErrorCode::INVITE_NOT_VALID);
        }
    });
}

/// Codes cannot be tried without end, and no password is hashed for them: the server here has no
/// room for ten.
#[test]
fn wrong_codes_are_limited_and_cheap() {
    in_database!("duydas_w_codes", |config| {
        let server = Running::with(config, None, Rules::default());
        let wrong = |n: usize| {
            let code = format!("duydas_i_{n:032x}");
            sign_up_with(&mut Browser::new(server.address), "ada", &code)
        };
        thread::scope(|scope| {
            for n in 0..10 {
                let wrong = &wrong;
                scope.spawn(move || refused(&wrong(n), 403, ErrorCode::INVITE_NOT_VALID));
            }
        });
        refused(&wrong(10), 429, ErrorCode::RATE_LIMITED);
    });
}

#[test]
fn what_makes_no_sense_is_refused() {
    in_database!("duydas_w_wrong", |config| {
        let server = Running::with(config, None, Rules::default());
        let once = |method: &str, path: &str, fields: &[(&str, &str)], body: &[u8]| {
            let mut browser = Browser::new(server.address);
            browser.say(method, path, fields, body);
            browser.hear().expect("an answer")
        };
        refused(
            &sign_up(&mut Browser::new(server.address), "ada"),
            403,
            ErrorCode::NOT_ALLOWED,
        );
        assert!(
            account::password_of(&mut open(config), "ada")
                .expect("read")
                .is_none()
        );
        refused(&once("GET", "/", &[], b""), 404, ErrorCode::NOT_ALLOWED);
        let wrong = once("GET", "/v1/sessions", &[], b"");
        refused(&wrong, 405, ErrorCode::INVALID);
        assert_eq!(wrong.field("allow"), Some("POST"));
        for kind in ["text/plain", "application/x-www-form-urlencoded"] {
            let reply = once("POST", "/v1/sessions", &[("Content-Type", kind)], b"");
            refused(&reply, 415, ErrorCode::INVALID);
        }
        refused(
            &once("POST", "/v1/sessions", &[PROTOBUF], b"\x0a\x05x"),
            400,
            ErrorCode::INVALID,
        );
        let long = once("POST", "/v1/sessions", &[PROTOBUF], &[0; 5000]);
        assert_eq!(long.status, 413);
        let none = once("GET", "/v1/channels", &[], b"");
        refused(&none, 401, ErrorCode::UNAUTHORIZED);
        // A refresh token is not for this.
        let made_up = format!("Bearer duydas_r_{}", "0".repeat(96));
        let reply = once("GET", "/v1/channels", &[("Authorization", &made_up)], b"");
        refused(&reply, 401, ErrorCode::UNAUTHORIZED);
        let mut browser = Browser::new(server.address);
        for (name, device) in [("Ada", "x"), ("ada", ""), ("a", "x")] {
            let body = SignIn {
                name: name.to_owned(),
                password: FIRST.to_owned(),
                device: device.to_owned(),
                code: String::new(),
            };
            let reply = post(&mut browser, "/v1/sessions", None, &body);
            refused(&reply, 400, ErrorCode::INVALID);
        }
    });
}

/// Whether there is such a user cannot be told from the answers, and right ones cost nothing.
#[test]
fn passwords_cannot_be_tried_for_ever() {
    in_database!("duydas_w_tries", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        tokens(&sign_up(browser, "ada"));
        for _ in 0..12 {
            tokens(&sign_in(browser, "ada", FIRST));
        }
        for name in ["ada", "nobody"] {
            for _ in 0..10 {
                refused(
                    &sign_in(browser, name, SECOND),
                    401,
                    ErrorCode::UNAUTHORIZED,
                );
            }
            let error = refused(
                &sign_in(browser, name, SECOND),
                429,
                ErrorCode::RATE_LIMITED,
            );
            assert!(
                error
                    .retry_after_ms
                    .is_some_and(|ms| (30_000..=60_000).contains(&ms))
            );
        }
        // From here, others cannot be tried without end either.
        let mut tried = 0;
        while tried < 20 && sign_in(browser, &format!("user{tried}"), SECOND).status == 401 {
            tried += 1;
        }
        assert!((10..15).contains(&tried), "{tried}");
    });
}

#[test]
fn tokens_cannot_be_tried_for_ever() {
    in_database!("duydas_w_tokens", |config| {
        let rules = Rules {
            behind_proxy: true,
            ..OPEN
        };
        let server = Running::with(config, None, rules);
        let browser = &mut Browser::new(server.address);
        let good = tokens(&sign_up(browser, "ada"));
        let mut from = |address: &str, token: &str| {
            let bearer = format!("Bearer {token}");
            let fields = [("Authorization", &*bearer), ("X-Forwarded-For", address)];
            browser.say("GET", "/v1/channels", &fields, b"");
            browser.hear().expect("an answer").status
        };
        // Each has another session's number, and the client says that it is always someone else.
        let mut tried = 0;
        while tried < 150 {
            let token = format!("duydas_a_{tried:032x}{}", "0".repeat(64));
            if from(&format!("10.0.0.{tried}, 192.0.2.1"), &token) != 401 {
                break;
            }
            tried += 1;
        }
        assert!((100..120).contains(&tried), "{tried}");
        assert_eq!(from("192.0.2.1", &good.access_token), 429);
        assert_eq!(from("192.0.2.2", &good.access_token), 200);
        // The gateway counts too, for the address of the connection here.
        let made_up = format!("duydas_a_{}", "0".repeat(96));
        let open = |token: &str| Wire::open(server.address, None, GATEWAY, Some(token)).err();
        let mut tried = 0;
        while tried < 150 && open(&made_up) == Some(Status(401)) {
            tried += 1;
        }
        assert!((100..120).contains(&tried), "{tried}");
        assert_eq!(open(&good.access_token), Some(Status(429)));
    });
}

/// It has asked, and the server stops. What was begun is answered.
#[test]
fn a_request_is_answered_although_the_server_stops() {
    in_database!("duydas_w_stops", |config| {
        let mut server = Running::with(config, None, OPEN);
        let mut browser = Browser::new(server.address);
        let good = tokens(&sign_up(&mut browser, "ada"));
        let database = &mut open(config);
        let mut locked = database.begin(Isolation::ReadCommitted).expect("begun");
        locked.batch(LOCK).expect("locked");
        let bearer = format!("Bearer {}", good.access_token);
        let fields = [("Authorization", &*bearer)];
        browser.say("GET", "/v1/channels", &fields, b"");
        waiting(config, WAITS);
        server.handle.stop();
        locked.commit().expect("done");
        assert_eq!(browser.hear().expect("an answer").status, 200);
        assert_eq!(browser.hear_end(), None);
        drop(browser);
        server.stop(Vec::new());
    });
}

const LOCK: &str = "LOCK TABLE sessions IN ACCESS EXCLUSIVE MODE";
const WAITS: &str = "SELECT count(*) FROM pg_stat_activity
     WHERE datname = current_database() AND wait_event_type = 'Lock'";

fn sessions(config: &Config) -> i64 {
    let rows = open(config).query("SELECT count(*) FROM sessions", &[]);
    let rows = rows.expect("rows");
    rows.get(0).expect("a row").get(0).expect("a number")
}

/// Nobody would have its tokens.
#[test]
fn no_session_begins_for_a_client_that_left() {
    in_database!("duydas_w_left", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        tokens(&sign_up(browser, "ada"));
        let database = &mut open(config);
        let mut locked = database.begin(Isolation::ReadCommitted).expect("begun");
        locked
            .batch("LOCK TABLE users IN ACCESS EXCLUSIVE MODE")
            .expect("locked");
        let mut leaves = Browser::new(server.address);
        let body = SignIn {
            name: "ada".to_owned(),
            password: FIRST.to_owned(),
            device: "x".to_owned(),
            code: String::new(),
        };
        leaves.say("POST", "/v1/sessions", &[PROTOBUF], &body.encode());
        waiting(config, WAITS);
        drop(leaves);
        // Until the server has noticed.
        thread::sleep(Duration::from_millis(500));
        locked.commit().expect("done");
        // This one comes after it.
        tokens(&sign_in(browser, "ada", FIRST));
        thread::sleep(Duration::from_millis(500));
        assert_eq!(sessions(config), 2);
    });
}

/// The database ends a session, and the server does not hear of it. The client on the gateway must
/// not stay.
#[test]
fn a_session_that_may_have_ended_is_looked_at() {
    in_database!("duydas_w_doubt", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let mut good = tokens(&sign_up(browser, "ada"));
        // The second lets the token be read, and only what comes after that waits.
        for (refreshes, lock) in [(true, LOCK), (false, "LOCK TABLE sessions IN SHARE MODE")] {
            let mut wire = connect(&server, &good.access_token);
            let database = &mut open(config);
            let mut locked = database.begin(Isolation::ReadCommitted).expect("begun");
            locked.batch(lock).expect("locked");
            let reply = thread::scope(|scope| {
                let asks = scope.spawn(|| {
                    let browser = &mut Browser::new(server.address);
                    if refreshes {
                        refresh(browser, &good.refresh_token, 1)
                    } else {
                        ask(
                            browser,
                            "DELETE",
                            "/v1/sessions/current",
                            &good.access_token,
                        )
                    }
                });
                waiting(config, WAITS);
                // The gateway cannot look before this is over.
                locked.batch(LOCK).expect("locked");
                locked.batch("DELETE FROM sessions").expect("deleted");
                let cut = "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
                     WHERE datname = current_database() AND wait_event_type = 'Lock'";
                open(config).query(cut, &[]).expect("cut");
                asks.join().expect("an answer")
            });
            refused(&reply, 503, ErrorCode::INTERNAL);
            locked.commit().expect("done");
            assert_eq!(wire.closed(), Some(close::UNAUTHORIZED));
            good = tokens(&sign_in(browser, "ada", FIRST));
        }
    });
}

/// It says that it sends nothing more, and waits.
#[test]
fn a_client_that_only_listens_is_answered() {
    in_database!("duydas_w_half", |config| {
        let own = issue(&Request::default(), None).expect("a certificate");
        let identity = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
        let identity = Arc::new(identity.expect("an identity"));
        let trust = Arc::new(ClientConfig::new(own.certificate.as_bytes()).expect("trust"));
        let plain = Running::with(config, None, OPEN);
        let secure = Running::with(config, Some(identity), OPEN);
        let good = tokens(&sign_up(&mut Browser::new(plain.address), "ada"));
        let request = format!(
            "GET /v1/channels HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\n\r\n",
            good.access_token
        );
        for (server, trust) in [(&plain, None), (&secure, Some(&trust))] {
            let database = &mut open(config);
            let mut locked = database.begin(Isolation::ReadCommitted).expect("begun");
            locked.batch(LOCK).expect("locked");
            let answer = thread::scope(|scope| {
                let answer = scope.spawn(|| hear_after_the_end(server.address, trust, &request));
                waiting(config, WAITS);
                thread::sleep(Duration::from_millis(200));
                locked.commit().expect("done");
                answer.join().expect("an answer")
            });
            assert!(
                answer.starts_with(b"HTTP/1.1 200 OK"),
                "{}",
                trust.is_some()
            );
        }
    });
}

#[test]
fn a_token_is_not_refreshed_all_the_time() {
    in_database!("duydas_w_refresh", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let first = tokens(&sign_up(browser, "ada"));
        let next = tokens(&refresh(browser, &first.refresh_token, 1));
        for _ in 1..10 {
            assert_eq!(tokens(&refresh(browser, &first.refresh_token, 1)), next);
        }
        let again = refresh(browser, &first.refresh_token, 1);
        refused(&again, 429, ErrorCode::RATE_LIMITED);
        // Others are not held up.
        tokens(&sign_in(browser, "ada", FIRST));
    });
}

/// It costs as much to check as a wrong one.
#[test]
fn a_right_password_is_not_checked_all_the_time() {
    in_database!("duydas_w_right", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        tokens(&sign_up(browser, "ada"));
        let begun = Instant::now();
        let right = (0..40).take_while(|_| sign_in(browser, "ada", FIRST).status == 200);
        let right = right.count();
        let more = begun.elapsed().as_secs() as usize / 10;
        assert!((30..=31 + more).contains(&right), "{right}");
    });
}

/// Good tokens cost their address nothing, and neither does a request without one.
#[test]
fn whoever_comes_back_often_is_let_in() {
    in_database!("duydas_w_often", |config| {
        let server = Running::with(config, None, OPEN);
        let good = tokens(&sign_up(&mut Browser::new(server.address), "ada"));
        let open = |token: &str| Wire::open(server.address, None, GATEWAY, Some(token)).err();
        for _ in 0..150 {
            assert_eq!(open("nonsense"), Some(Status(401)));
        }
        for _ in 0..150 {
            assert_eq!(open(&good.access_token), None);
        }
    });
}

/// One address cannot have all the room that there is, and what waits is answered.
#[test]
fn an_address_has_only_so_much_room() {
    in_database!("duydas_w_room", |config| {
        let rules = Rules {
            behind_proxy: true,
            ..OPEN
        };
        let server = Running::with(config, None, rules);
        let good = tokens(&sign_up(&mut Browser::new(server.address), "ada"));
        let database = &mut open(config);
        let mut locked = database.begin(Isolation::ReadCommitted).expect("begun");
        locked.batch(LOCK).expect("locked");
        let bearer = format!("Bearer {}", good.access_token);
        let fields = [
            ("Authorization", &*bearer),
            ("X-Forwarded-For", "192.0.2.1"),
        ];
        let mut all: Vec<Browser> = (0..100).map(|_| Browser::new(server.address)).collect();
        for browser in &mut all {
            browser.say("GET", "/v1/channels", &fields, b"");
        }
        waiting(config, WAITS);
        thread::sleep(Duration::from_millis(500));
        let try_from = |address: &str| {
            let mut browser = Browser::new(server.address);
            let body = SignIn {
                name: "nobody".to_owned(),
                password: FIRST.to_owned(),
                device: "x".to_owned(),
                code: String::new(),
            };
            let fields = [PROTOBUF, ("X-Forwarded-For", address)];
            browser.say("POST", "/v1/sessions", &fields, &body.encode());
            browser
        };
        let reply = try_from("192.0.2.1").hear().expect("an answer");
        refused(&reply, 429, ErrorCode::RATE_LIMITED);
        let mut other = try_from("192.0.2.2");
        locked.commit().expect("done");
        for browser in &mut all {
            assert_eq!(browser.hear().expect("an answer").status, 200);
        }
        assert_eq!(other.hear().expect("an answer").status, 401);
        assert_eq!(try_from("192.0.2.1").hear().expect("one").status, 401);
    });
}

/// Pages end where they get too long, and one connection takes them all.
#[test]
fn a_long_history_comes_in_pages() {
    in_database!("duydas_w_long", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let good = tokens(&sign_up(browser, "ada"));
        let ada = user_of(config, "ada");
        let database = &mut open(config);
        let genel = store::create_channel(database, ada, "genel").expect("a channel");
        let content = "x".repeat(16 * 1024);
        for n in 0..40_u8 {
            store::send_message(database, ada, genel, [n; 16], &content, 16 * 1024).expect("sent");
        }
        let (mut before, mut pages) = (41, Vec::new());
        loop {
            let path = format!("/v1/channels/{genel}/messages?limit=100&before={before}");
            let reply = ask(browser, "GET", &path, &good.access_token);
            let page = Messages::decode(&reply.body).expect("messages");
            pages.push(page.messages.len());
            before = page.messages.last().expect("one").sequence;
            if !page.more {
                break;
            }
        }
        assert_eq!((before, pages), (1, vec![16, 16, 8]));
        // The second one waits until the first was taken.
        let request = format!(
            "GET /v1/channels/{genel}/messages?limit=100 HTTP/1.1\r\nHost: x\r\n\
             Authorization: Bearer {}\r\n",
            good.access_token
        );
        let mut socket = TcpStream::connect(server.address).expect("a connection");
        let both = format!("{request}\r\n{request}Connection: close\r\n\r\n");
        socket.write_all(both.as_bytes()).expect("sent");
        let mut answers = Vec::new();
        socket.read_to_end(&mut answers).expect("answers");
        let heads = answers
            .windows(15)
            .filter(|part| part == b"HTTP/1.1 200 OK");
        assert_eq!(heads.count(), 2);
        assert!(answers.len() > 2 * 16 * 16 * 1024);
        // It says at once that it sends nothing more, and takes its time.
        let request = format!(
            "GET /v1/channels/{genel}/messages?limit=100 HTTP/1.1\r\nHost: x\r\n\
             Authorization: Bearer {}\r\n\r\n",
            good.access_token
        );
        for wait in [0, 300] {
            let mut socket = TcpStream::connect(server.address).expect("a connection");
            socket.write_all(request.as_bytes()).expect("sent");
            thread::sleep(Duration::from_millis(wait));
            socket.shutdown(Shutdown::Write).expect("no more");
            let (mut answer, mut piece) = (Vec::new(), vec![0; 32 * 1024]);
            loop {
                let read = socket.read(&mut piece).expect("an answer");
                if read == 0 {
                    break;
                }
                answer.extend_from_slice(&piece[..read]);
                thread::sleep(Duration::from_millis(20));
            }
            let head = answer.windows(4).position(|part| part == b"\r\n\r\n");
            let body = &answer[head.expect("a head") + 4..];
            assert_eq!(Messages::decode(body).expect("whole").messages.len(), 16);
        }
    });
}

/// Many at once from one address, each with a long answer that it takes at once: none waits.
#[test]
fn those_who_take_their_answers_have_room() {
    in_database!("duydas_w_office", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let first = tokens(&sign_up(browser, "ada"));
        let ada = user_of(config, "ada");
        let database = &mut open(config);
        let genel = store::create_channel(database, ada, "genel").expect("a channel");
        let content = "x".repeat(16 * 1024);
        for n in 0..2 {
            store::send_message(database, ada, genel, [n; 16], &content, 16 * 1024).expect("sent");
        }
        let path = format!("/v1/channels/{genel}/messages");
        let all: Vec<_> = (0..3)
            .map(|_| tokens(&sign_in(browser, "ada", FIRST)))
            .chain([first])
            .collect();
        thread::scope(|scope| {
            for part in 0..8 {
                let (all, path, server) = (&all, &path, &server);
                scope.spawn(move || {
                    for n in 0..40 {
                        let good = &all[(part + n) % all.len()];
                        let browser = &mut Browser::new(server.address);
                        let reply = ask(browser, "GET", path, &good.access_token);
                        assert_eq!(reply.status, 200, "{part} {n}");
                    }
                });
            }
        });
        // Nor do requests that wait for the answer before.
        let begun = Instant::now();
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\n",
            all[0].access_token
        );
        let mut socket = TcpStream::connect(server.address).expect("a connection");
        let mut requests = format!("{request}\r\n").repeat(9);
        requests.push_str(&format!("{request}Connection: close\r\n\r\n"));
        socket.write_all(requests.as_bytes()).expect("sent");
        let mut answers = Vec::new();
        socket.read_to_end(&mut answers).expect("answers");
        assert!(answers.len() > 10 * 32 * 1024);
        assert!(begun.elapsed() < Duration::from_secs(5), "{begun:?}");
    });
}

/// What they leave waiting is all that one address may have, until they go.
#[test]
fn those_who_do_not_take_their_answers_have_no_more_room() {
    in_database!("duydas_w_stuck", |config| {
        let server = Running::with(config, None, OPEN);
        let all = sessions_of(&server, "ada", 11);
        many_channels(config);
        let stuck: Vec<TcpStream> = (0..100)
            .map(|n| ask_and_do_not_read(&server, &all[n % 10].access_token))
            .collect();
        until(&server, &all[10].access_token, 429);
        // It stays so.
        thread::sleep(Duration::from_secs(1));
        until(&server, &all[10].access_token, 429);
        drop(stuck);
        until(&server, &all[10].access_token, 200);
    });
}

/// They would have no room any more if one that goes away kept its place.
#[test]
fn whoever_goes_away_while_taking_an_answer_leaves() {
    in_database!("duydas_w_leave", |config| {
        let server = Running::with(config, None, OPEN);
        let all = sessions_of(&server, "ada", 11);
        many_channels(config);
        for n in 0..120 {
            let socket = ask_and_do_not_read(&server, &all[n % 10].access_token);
            if n % 10 == 0 {
                // Long enough for an answer to wait in the server.
                thread::sleep(Duration::from_millis(100));
            }
            drop(socket);
        }
        until(&server, &all[10].access_token, 200);
        // One that only says that it sends nothing more gets all of it.
        let good = &all[10];
        let request = format!(
            "GET /v1/channels HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\n\r\n",
            good.access_token
        );
        let mut socket = TcpStream::connect(server.address).expect("a connection");
        socket.write_all(request.as_bytes()).expect("sent");
        socket.read_exact(&mut [0; 15]).expect("an answer");
        socket.shutdown(Shutdown::Write).expect("no more");
        thread::sleep(Duration::from_millis(200));
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).expect("the rest");
        assert!(rest.len() > 2_000_000, "{}", rest.len());
    });
}

/// More passwords at once than are checked, and a database that is away.
#[test]
fn whoever_finds_no_room_is_told_so() {
    in_database!("duydas_w_busy", |config| {
        let server = Running::with(config, None, OPEN);
        thread::scope(|scope| {
            for n in 0..10 {
                let server = &server;
                scope.spawn(move || {
                    let browser = &mut Browser::new(server.address);
                    let reply = sign_in(browser, &format!("user{n}"), FIRST);
                    if reply.status != 401 {
                        refused(&reply, 503, ErrorCode::INTERNAL);
                    }
                });
            }
        });
        let mut away = config.clone();
        away.database = "duydas_w_nowhere".to_owned();
        let server = Running::with_log(&away, [7; 16], None, OPEN);
        // It costs nothing of what the name may try.
        for _ in 0..15 {
            let browser = &mut Browser::new(server.address);
            refused(&sign_in(browser, "ada", FIRST), 503, ErrorCode::INTERNAL);
            refused(&sign_up(browser, "ada"), 503, ErrorCode::INTERNAL);
        }
    });
}

/// Requests that come at once are answered in their order, and those that break off do no harm.
#[test]
fn many_ask_at_the_same_time() {
    in_database!("duydas_w_many", |config| {
        let server = Running::with(config, None, OPEN);
        let mut browser = Browser::new(server.address);
        let good = tokens(&sign_up(&mut browser, "ada"));
        thread::scope(|scope| {
            for n in 0..30 {
                let (server, good) = (&server, &good);
                scope.spawn(move || {
                    let request = format!(
                        "GET /v1/channels HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\n\r\n",
                        good.access_token
                    );
                    if n % 3 == 0 {
                        let mut socket = TcpStream::connect(server.address).expect("a connection");
                        socket.write_all(request.as_bytes()).expect("sent");
                        return;
                    }
                    let mut browser = Browser::new(server.address);
                    for _ in 0..3 {
                        let reply = ask(&mut browser, "GET", "/v1/channels", &good.access_token);
                        assert_eq!(reply.status, 200);
                    }
                });
            }
        });
        let ada = user_of(config, "ada");
        let database = &mut open(config);
        store::create_channel(database, ada, "genel").expect("a channel");
        // Two at once on one connection.
        let mut socket = TcpStream::connect(server.address).expect("a connection");
        let head = format!(
            "HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\n",
            good.access_token
        );
        let both =
            format!("GET /v1/channels {head}\r\nGET /v1/nothing {head}Connection: close\r\n\r\n");
        socket.write_all(both.as_bytes()).expect("sent");
        let mut answer = Vec::new();
        socket.read_to_end(&mut answer).expect("both");
        let answer = String::from_utf8_lossy(&answer);
        let (channels, nothing) = (answer.find("genel"), answer.find("404 Not Found"));
        assert!(answer.starts_with("HTTP/1.1 200 OK"));
        assert!(channels.is_some() && channels < nothing, "{answer}");
        // The gateway behind a request on the same connection.
        let mut socket = TcpStream::connect(server.address).expect("a connection");
        let both = format!(
            "GET /v1/channels {head}\r\nGET /v1/gateway {head}Connection: Upgrade\r\n\
             Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        socket.write_all(both.as_bytes()).expect("sent");
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\n") || !answer.windows(4).any(|part| part == b" 101") {
            let mut piece = [0; 1024];
            let read = socket.read(&mut piece).expect("an answer");
            assert!(read > 0, "{}", String::from_utf8_lossy(&answer));
            answer.extend_from_slice(&piece[..read]);
        }
    });
}

/// It takes a little all the time, so nothing else ends it.
#[test]
#[ignore = "takes more than a minute"]
fn a_client_cannot_take_a_long_answer_for_ever() {
    in_database!("duydas_w_slow", |config| {
        let server = Running::with(config, None, OPEN);
        let all = sessions_of(&server, "ada", 11);
        many_channels(config);
        let begun = Instant::now();
        let mut slow: Vec<TcpStream> = (0..100)
            .map(|n| ask_and_do_not_read(&server, &all[n % 10].access_token))
            .collect();
        until(&server, &all[10].access_token, 429);
        // With half of that, Windows reports nothing taken for 30 seconds, which ends it before.
        let mut piece = vec![0; 16 * 1024];
        while begun.elapsed() < Duration::from_secs(50) {
            for socket in &mut slow {
                socket.read_exact(&mut piece).expect("still there");
            }
            thread::sleep(Duration::from_secs(1));
        }
        // That is all that an address may have under way.
        until(&server, &all[10].access_token, 429);
        thread::sleep(Duration::from_secs(75).saturating_sub(begun.elapsed()));
        until(&server, &all[10].access_token, 200);
        for socket in &mut slow {
            let mut rest = Vec::new();
            let _ = socket.read_to_end(&mut rest);
            assert!(rest.len() < 8_000_000, "{}", rest.len());
        }
    });
}

/// Someone runs the server from the app, and those who are connected notice it.
#[test]
fn channels_and_invites_are_made_over_https() {
    in_database!("duydas_w_manage", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let ada = tokens(&sign_up(browser, "ada")).access_token;
        let bob = tokens(&sign_up(browser, "bob")).access_token;
        let name = || "Çay ocağı".to_owned();
        let new = NewChannel { name: name() };
        let no = post(browser, "/v1/channels", Some(&ada), &new);
        refused(&no, 403, ErrorCode::NOT_ALLOWED);

        let manager = Permissions::MANAGE_CHANNELS | Permissions::CREATE_INVITES;
        let database = &mut open(config);
        role::create(database, "yönetici", manager).expect("a role");
        role::give(database, "yönetici", user_of(config, "ada")).expect("given");
        let me = Me::decode(&ask(browser, "GET", "/v1/me", &ada).body).expect("me");
        assert_eq!(
            (me.user_id, &*me.name),
            (user_of(config, "ada").cast_unsigned(), "ada")
        );
        assert_eq!(me.permissions, (manager | common::AT_FIRST).bits());

        let wire = &mut connect(&server, &bob);
        let her_wire = &mut connect(&server, &ada);
        let made = post(browser, "/v1/channels", Some(&ada), &new);
        let made = Channel::decode(&made.body).expect("a channel");
        let resync = her_wire.next();
        assert!(
            matches!(&resync, Ok(ServerFrameKind::Resync(r)) if r.channel_id == made.id),
            "{resync:?}"
        );
        assert_eq!(made.name, name());
        let wrong = NewChannel {
            name: "\n".to_owned(),
        };
        let wrong = post(browser, "/v1/channels", Some(&ada), &wrong);
        refused(&wrong, 400, ErrorCode::INVALID);

        let members = format!("/v1/channels/{}/members", made.id);
        let member = |name: &str| NewMember {
            name: name.to_owned(),
        };
        let none = ask(browser, "GET", &members, &bob);
        refused(&none, 404, ErrorCode::NOT_ALLOWED);
        let added = post(browser, &members, Some(&ada), &member("bob"));
        assert_eq!((added.status, added.body.len()), (204, 0));
        // The gateway is told, and does not find it out by the note, which nobody reads here.
        let resync = wire.next();
        let is_new =
            |channel| matches!(&resync, Ok(ServerFrameKind::Resync(r)) if r.channel_id == channel);
        assert!(is_new(made.id), "{resync:?}");
        let nobody = post(browser, &members, Some(&ada), &member("cem"));
        refused(&nobody, 404, ErrorCode::NO_SUCH_USER);
        let wrong = post(browser, &members, Some(&ada), &member("Cem!"));
        refused(&wrong, 400, ErrorCode::INVALID);
        let list = Members::decode(&ask(browser, "GET", &members, &bob).body).expect("a list");
        let names: Vec<_> = list.members.iter().map(|member| &*member.name).collect();
        assert_eq!(names, ["ada", "bob"]);

        let bobs = format!("{members}/{}", list.members[1].user_id);
        let adas = format!("{members}/{}", list.members[0].user_id);
        refused(
            &ask(browser, "DELETE", &adas, &bob),
            403,
            ErrorCode::NOT_ALLOWED,
        );
        assert_eq!(ask(browser, "DELETE", &bobs, &ada).status, 204);
        let gone = wire.next();
        assert!(
            matches!(&gone, Ok(ServerFrameKind::ChannelGone(g)) if g.channel_id == made.id),
            "{gone:?}"
        );

        let new = |accounts| NewInvite {
            accounts,
            days: 7,
            channels: vec![ChannelId { id: made.id }],
        };
        refused(
            &post(browser, "/v1/invites", Some(&bob), &new(1)),
            403,
            ErrorCode::NOT_ALLOWED,
        );
        for wrong in [0, 1001, u32::MAX] {
            let wrong = post(browser, "/v1/invites", Some(&ada), &new(wrong));
            refused(&wrong, 400, ErrorCode::INVALID);
        }
        let mut long = new(1);
        long.channels = vec![ChannelId { id: made.id }; 101];
        let long = post(browser, "/v1/invites", Some(&ada), &long);
        refused(&long, 409, ErrorCode::TOO_MANY);
        let invite = post(browser, "/v1/invites", Some(&ada), &new(2));
        assert_eq!(invite.status, 200);
        let invite = MadeInvite::decode(&invite.body).expect("an invite");
        tokens(&sign_up_with(browser, "cem", &invite.code));
        let list = Invites::decode(&ask(browser, "GET", "/v1/invites", &ada).body).expect("a list");
        let [one] = &list.invites[..] else {
            panic!("{list:?}");
        };
        assert_eq!(
            (one.id, one.accounts_left, &*one.made_by, one.holds),
            (invite.id, 1, "ada", true)
        );
        assert_eq!(one.channels, new(1).channels);
        let path = format!("/v1/invites/{}", invite.id);
        refused(
            &ask(browser, "DELETE", &path, &bob),
            404,
            ErrorCode::NOT_ALLOWED,
        );
        assert_eq!(ask(browser, "DELETE", &path, &ada).status, 204);
        let late = sign_up_with(browser, "derya", &invite.code);
        refused(&late, 403, ErrorCode::INVITE_NOT_VALID);
        let list = Members::decode(&ask(browser, "GET", &members, &ada).body).expect("a list");
        assert_eq!(list.members.len(), 2, "ada and cem");

        // If nobody knows whether it was done, the gateway looks. Here it finds another channel, of
        // which it was not told.
        let (ada_id, bob_id) = (user_of(config, "ada"), user_of(config, "bob"));
        let other = store::create_channel(database, ada_id, "Sessiz").expect("a channel");
        store::add_member(database, other, bob_id).expect("added");
        database.batch(NO_COMMIT).expect("a trigger");
        let failed = post(browser, &members, Some(&ada), &member("bob"));
        assert_eq!(failed.status, 503);
        let resync = wire.next();
        assert!(
            matches!(&resync, Ok(ServerFrameKind::Resync(r)) if r.channel_id == other.cast_unsigned()),
            "{resync:?}"
        );

        // A path that takes two methods says so.
        let other = ask(browser, "DELETE", "/v1/invites", &ada);
        assert_eq!(
            (other.status, other.field("allow")),
            (405, Some("GET, POST"))
        );
    });
}

#[test]
fn whoever_has_an_authenticator_signs_in_with_a_code() {
    in_database!("duydas_w_second", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let database = &mut open(config);
        let ada = tokens(&sign_up(browser, "ada")).access_token;
        let (new, confirm, remove) = (
            "/v1/authenticator",
            "/v1/authenticator/confirm",
            "/v1/authenticator/remove",
        );
        let with = |password: &str| NewAuthenticator {
            password: password.to_owned(),
        };
        let shown = |code: &str| ConfirmAuthenticator {
            code: code.to_owned(),
        };
        let off = |password: &str, code: &str| RemoveAuthenticator {
            password: password.to_owned(),
            code: code.to_owned(),
        };
        let sign_in = |browser: &mut Browser, code: &str| {
            let sign_in = SignIn {
                name: "ada".to_owned(),
                password: FIRST.to_owned(),
                device: "Telefon".to_owned(),
                code: code.to_owned(),
            };
            post(browser, "/v1/sessions", None, &sign_in)
        };
        let has_one = |browser: &mut Browser| {
            let me = ask(browser, "GET", "/v1/me", &ada);
            Me::decode(&me.body).expect("me").has_authenticator
        };

        let none = post(browser, confirm, Some(&ada), &shown("123456"));
        refused(&none, 403, ErrorCode::NOT_ALLOWED);
        let no = post(browser, new, Some(&ada), &with(SECOND));
        refused(&no, 403, ErrorCode::NOT_ALLOWED);
        // It is not read to its end, so that connection is over.
        let other = &mut Browser::new(server.address);
        assert_eq!(post(other, new, None, &with(FIRST)).status, 401);
        let made = post(browser, new, Some(&ada), &with(FIRST));
        assert_eq!(made.status, 200);
        let secret = Authenticator::decode(&made.body).expect("one").secret;
        let old = code(database, &secret, -5);
        let no = post(browser, confirm, Some(&ada), &shown(&old));
        refused(&no, 403, ErrorCode::CODE_WRONG);
        assert!(!has_one(browser));
        let now = code(database, &secret, 0);
        let on = post(browser, confirm, Some(&ada), &shown(&now));
        assert_eq!(on.status, 200);
        let codes = RecoveryCodes::decode(&on.body).expect("codes").codes;
        assert_eq!(codes.len(), 10);
        assert!(has_one(browser));
        let another = post(browser, new, Some(&ada), &with(FIRST));
        refused(&another, 403, ErrorCode::HAS_AUTHENTICATOR);

        // The app asks without one at first, so that costs nothing.
        for _ in 0..12 {
            refused(&sign_in(browser, ""), 403, ErrorCode::CODE_NEEDED);
        }
        let next = code(database, &secret, 1);
        tokens(&sign_in(browser, &next));
        tokens(&sign_in(browser, &codes[0].code));

        // The old password alone does not do either.
        let change = |code: &str| ChangePassword {
            old_password: FIRST.to_owned(),
            new_password: SECOND.to_owned(),
            device: "Dizüstü".to_owned(),
            code: code.to_owned(),
        };
        let no = post(browser, "/v1/password", Some(&ada), &change(""));
        refused(&no, 403, ErrorCode::CODE_NEEDED);
        let no = post(browser, remove, Some(&ada), &off(FIRST, ""));
        refused(&no, 403, ErrorCode::CODE_NEEDED);
        let no = post(browser, remove, Some(&ada), &off(SECOND, &codes[1].code));
        refused(&no, 403, ErrorCode::NOT_ALLOWED);
        let done = post(browser, remove, Some(&ada), &off(FIRST, &codes[1].code));
        assert_eq!((done.status, done.body.len()), (204, 0));
        assert!(!has_one(browser));
        tokens(&sign_in(browser, ""));

        // It can be turned on again.
        let made = post(browser, new, Some(&ada), &with(FIRST));
        let secret = Authenticator::decode(&made.body).expect("one").secret;
        let now = code(database, &secret, 0);
        let on = post(browser, confirm, Some(&ada), &shown(&now));
        assert_eq!(on.status, 200);
        // After very many wrong ones only a recovery code is good.
        let sql = "UPDATE authenticators SET wrong = 100";
        database.batch(sql).expect("set");
        let codes = RecoveryCodes::decode(&on.body).expect("codes").codes;
        let next = code(database, &secret, 1);
        refused(&sign_in(browser, &next), 403, ErrorCode::CODES_PAUSED);
        tokens(&sign_in(browser, &codes[0].code));
    });
}

/// Whoever has the password and guesses codes is held up like one who guesses passwords, and so is
/// whoever has a session and guesses the password.
#[test]
fn wrong_codes_cost_as_much_as_wrong_passwords() {
    in_database!("duydas_w_costs", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let database = &mut open(config);
        let new = |browser: &mut Browser, token: &str, password: &str| {
            let new = NewAuthenticator {
                password: password.to_owned(),
            };
            post(browser, "/v1/authenticator", Some(token), &new)
        };
        let remove = |browser: &mut Browser, token: &str, code: &str| {
            let remove = RemoveAuthenticator {
                password: FIRST.to_owned(),
                code: code.to_owned(),
            };
            post(browser, "/v1/authenticator/remove", Some(token), &remove)
        };
        // Gives a code that is wrong, and one for recovery.
        let turn_on =
            |browser: &mut Browser, database: &mut duydas_postgres::Connection, token: &str| {
                let made = new(browser, token, FIRST);
                let secret = Authenticator::decode(&made.body).expect("one").secret;
                let confirm = ConfirmAuthenticator {
                    code: code(database, &secret, 0),
                };
                let on = post(browser, "/v1/authenticator/confirm", Some(token), &confirm);
                let codes = RecoveryCodes::decode(&on.body).expect("codes").codes;
                (code(database, &secret, -5), codes[0].code.clone())
            };
        let sign_in = |browser: &mut Browser, name: &str, code: &str| {
            let sign_in = SignIn {
                name: name.to_owned(),
                password: FIRST.to_owned(),
                device: "Telefon".to_owned(),
                code: code.to_owned(),
            };
            post(browser, "/v1/sessions", None, &sign_in)
        };
        let [ada, bob, cem] =
            ["ada", "bob", "cem"].map(|name| tokens(&sign_up(browser, name)).access_token);

        // Right ones cost nothing, and there are more than five here.
        for _ in 0..4 {
            let (_, recovery) = turn_on(browser, database, &cem);
            assert_eq!(remove(browser, &cem, &recovery).status, 204);
        }
        for _ in 0..5 {
            refused(&new(browser, &cem, SECOND), 403, ErrorCode::NOT_ALLOWED);
        }
        refused(&new(browser, &cem, FIRST), 429, ErrorCode::RATE_LIMITED);

        let (wrong, recovery) = turn_on(browser, database, &ada);
        for _ in 0..10 {
            refused(&sign_in(browser, "ada", &wrong), 403, ErrorCode::CODE_WRONG);
        }
        let last = sign_in(browser, "ada", &recovery);
        refused(&last, 429, ErrorCode::RATE_LIMITED);
        for _ in 0..5 {
            refused(&remove(browser, &ada, &wrong), 403, ErrorCode::CODES_PAUSED);
        }
        let last = remove(browser, &ada, &recovery);
        refused(&last, 429, ErrorCode::RATE_LIMITED);

        let (wrong, recovery) = turn_on(browser, database, &bob);
        let sql = "UPDATE authenticators SET wrong = 100";
        database.batch(sql).expect("set");
        for _ in 0..10 {
            let paused = sign_in(browser, "bob", &wrong);
            refused(&paused, 403, ErrorCode::CODES_PAUSED);
        }
        let last = sign_in(browser, "bob", &recovery);
        refused(&last, 429, ErrorCode::RATE_LIMITED);
    });
}

/// Whoever is removed stays connected without channels, and whoever is banned goes at once.
#[test]
fn users_are_removed_and_banned_over_https() {
    in_database!("duydas_w_bans", |config| {
        let server = Running::with(config, None, OPEN);
        let (channel, [ada, bob], [_, mut bobs]) = a_channel(config, &server);
        let browser = &mut Browser::new(server.address);
        let [ada_id, bob_id] = ["ada", "bob"].map(|name| user_of(config, name));
        let user = |id: i64| format!("/v1/users/{id}");
        let ban = |id: i64| format!("/v1/bans/{id}");
        for (method, path) in [
            ("DELETE", user(bob_id)),
            ("DELETE", ban(bob_id)),
            ("GET", "/v1/bans".to_owned()),
            ("GET", "/v1/record".to_owned()),
        ] {
            refused(
                &ask(browser, method, &path, &ada),
                403,
                ErrorCode::NOT_ALLOWED,
            );
        }
        let no = put(browser, &ban(bob_id), &ada);
        refused(&no, 403, ErrorCode::NOT_ALLOWED);
        let database = &mut open(config);
        role::create(database, "yönetici", Permissions::ADMINISTRATOR).expect("a role");
        role::give(database, "yönetici", ada_id).expect("given");
        let gone = ask(browser, "DELETE", &user(bob_id), &ada);
        assert_eq!((gone.status, gone.body.len()), (204, 0));
        let left = bobs.next();
        assert!(
            matches!(&left, Ok(ServerFrameKind::ChannelGone(gone))
                if gone.channel_id == channel.cast_unsigned()),
            "{left:?}"
        );
        assert_eq!(ask(browser, "GET", "/v1/channels", &bob).status, 200);
        for _ in 0..2 {
            assert_eq!(put(browser, &ban(bob_id), &ada).status, 204);
        }
        assert_eq!(bobs.closed(), Some(close::UNAUTHORIZED));
        let no = ask(browser, "GET", "/v1/channels", &bob);
        refused(&no, 401, ErrorCode::UNAUTHORIZED);
        // Only whoever has the password learns why.
        let no = sign_in(browser, "bob", SECOND);
        refused(&no, 401, ErrorCode::UNAUTHORIZED);
        // The password is right, so it does not count as a guess.
        for _ in 0..12 {
            let no = sign_in(browser, "bob", FIRST);
            refused(&no, 403, ErrorCode::BANNED);
        }

        let bans = ask(browser, "GET", "/v1/bans", &ada);
        let bans = Bans::decode(&bans.body).expect("bans").bans;
        assert_eq!(bans.len(), 1);
        assert_eq!(
            (bans[0].user_id, &*bans[0].name, &*bans[0].by),
            (bob_id.cast_unsigned(), "bob", "ada")
        );
        assert!(bans[0].at_ms > 1_700_000_000_000);
        for _ in 0..2 {
            assert_eq!(ask(browser, "DELETE", &ban(bob_id), &ada).status, 204);
        }
        assert_eq!(sign_in(browser, "bob", FIRST).status, 200);

        let mut record = |query: &str| {
            let reply = ask(browser, "GET", &format!("/v1/record{query}"), &ada);
            assert_eq!(reply.status, 200);
            Record::decode(&reply.body).expect("a record")
        };
        let all = record("");
        assert!(!all.more);
        let acts: Vec<_> = all
            .entries
            .iter()
            .map(|entry| (&*entry.by, entry.act))
            .collect();
        assert_eq!(
            acts,
            [
                ("ada", Act::LET_BACK),
                ("ada", Act::BANNED),
                ("ada", Act::REMOVED),
                ("", Act::GAVE_ROLE),
                ("", Act::TOOK_IN),
                // When it was made.
                ("", Act::TOOK_IN),
            ]
        );
        let role = &all.entries[3];
        assert_eq!((&*role.name, &*role.role_name), ("ada", "yönetici"));
        let taken_in = &all.entries[4];
        assert_eq!(
            (
                taken_in.user_id,
                taken_in.channel_id,
                &*taken_in.channel_name
            ),
            (bob_id.cast_unsigned(), channel.cast_unsigned(), "genel")
        );
        let page = record("?limit=2");
        assert!(page.more);
        assert_eq!(page.entries, all.entries[..2]);
        let page = record(&format!("?before={}&limit=4", page.entries[1].id));
        assert!(!page.more);
        assert_eq!(page.entries, all.entries[2..]);

        refused(
            &ask(browser, "DELETE", &user(999), &ada),
            404,
            ErrorCode::NOT_ALLOWED,
        );
        assert_eq!(ask(browser, "GET", &user(bob_id), &ada).status, 405);
        assert_eq!(ask(browser, "GET", &ban(bob_id), &ada).status, 405);
        assert_eq!(put(browser, "/v1/bans/x", &ada).status, 404);
        let wrong = ask(browser, "GET", "/v1/record?before=-1", &ada);
        refused(&wrong, 400, ErrorCode::INVALID);
    });
}

fn deleted(wire: &mut Wire) -> (u64, u64) {
    match wire.next() {
        Ok(ServerFrameKind::Event(event)) => match event.kind {
            Some(EventKind::MessageDeleted(deleted)) => (event.sequence, deleted.sequence),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// A channel with ada and bob, who are connected, and three messages of bob.
fn a_channel(config: &Config, server: &Running) -> (i64, [String; 2], [Wire; 2]) {
    let browser = &mut Browser::new(server.address);
    let tokens = ["ada", "bob"].map(|name| tokens(&sign_up(browser, name)).access_token);
    let [ada, bob] = ["ada", "bob"].map(|name| user_of(config, name));
    let database = &mut open(config);
    let channel = store::create_channel(database, ada, "genel").expect("a channel");
    store::add_member(database, channel, bob).expect("in");
    for id in 1..=3 {
        store::send_message(database, bob, channel, [id; 16], "metin", 8000).expect("sent");
    }
    let wires = tokens.each_ref().map(|token| {
        let mut wire = connect(server, token);
        let resync = wire.next();
        assert!(
            matches!(&resync, Ok(ServerFrameKind::Resync(r)) if r.sequence == 3),
            "{resync:?}"
        );
        wire
    });
    (channel, tokens, wires)
}

/// Whoever is connected hears of it at once.
#[test]
fn messages_are_deleted_over_https() {
    in_database!("duydas_w_delete", |config| {
        let server = Running::with(config, None, OPEN);
        let (channel, [ada, bob], mut wires) = a_channel(config, &server);
        let browser = &mut Browser::new(server.address);
        let path = |message: &str| format!("/v1/channels/{channel}/messages/{message}");
        let no = ask(browser, "DELETE", &path("1"), &ada);
        refused(&no, 403, ErrorCode::NOT_ALLOWED);
        let none = ask(browser, "DELETE", &path("9"), &bob);
        refused(&none, 404, ErrorCode::NOT_ALLOWED);
        let database = &mut open(config);
        role::create(database, "düzen", Permissions::MANAGE_MESSAGES).expect("a role");
        role::give(database, "düzen", user_of(config, "ada")).expect("given");
        for (token, message, number) in [(&bob, 2, 4), (&ada, 3, 5)] {
            for _ in 0..2 {
                let done = ask(browser, "DELETE", &path(&message.to_string()), token);
                assert_eq!((done.status, done.body.len()), (204, 0));
            }
            for wire in &mut wires {
                assert_eq!(deleted(wire), (number, message));
            }
        }
        let all = format!("/v1/channels/{channel}/messages");
        let left = ask(browser, "GET", &all, &ada);
        let left = Messages::decode(&left.body).expect("messages");
        let numbers: Vec<_> = left.messages.iter().map(|m| m.sequence).collect();
        assert_eq!((numbers, left.more), (vec![1], false));
        let other = ask(browser, "GET", &path("1"), &ada);
        assert_eq!(other.status, 405);
        assert_eq!(ask(browser, "DELETE", &path("x"), &ada).status, 404);
    });
}

/// Whoever is connected hears of it at once.
#[test]
fn messages_get_reactions_over_https() {
    in_database!("duydas_w_react", |config| {
        let server = Running::with(config, None, OPEN);
        let (channel, [ada, bob], mut wires) = a_channel(config, &server);
        let browser = &mut Browser::new(server.address);
        let (user, emoji) = (user_of(config, "ada"), "👍".to_owned());
        let path = |message: &str, emoji: &str| {
            format!("/v1/channels/{channel}/messages/{message}/reactions/{emoji}")
        };
        let thumb = path("2", "%F0%9F%91%8D");
        for (add, number, count) in [(true, 4, 1), (false, 5, 0), (true, 6, 1)] {
            for _ in 0..2 {
                let done = if add {
                    put(browser, &thumb, &ada)
                } else {
                    ask(browser, "DELETE", &thumb, &ada)
                };
                assert_eq!((done.status, done.body.len()), (204, 0));
            }
            let changed = ReactionChanged {
                sequence: 2,
                emoji: emoji.clone(),
                count,
                user_id: user.cast_unsigned(),
                added: add,
            };
            for wire in &mut wires {
                let Ok(ServerFrameKind::Event(event)) = wire.next() else {
                    panic!("no event");
                };
                assert_eq!(event.sequence, number);
                let expected = Some(EventKind::ReactionChanged(changed.clone()));
                assert_eq!(event.kind, expected);
            }
        }
        let all = format!("/v1/channels/{channel}/messages");
        for (token, mine) in [(&ada, true), (&bob, false)] {
            let page = ask(browser, "GET", &all, token);
            let page = Messages::decode(&page.body).expect("messages");
            let there: Vec<_> = page.messages.into_iter().map(|m| m.reactions).collect();
            let (count, emoji) = (1, emoji.clone());
            assert_eq!(
                there,
                [vec![], vec![Reaction { emoji, count, mine }], vec![]]
            );
        }
        for wrong in ["a", "%F0%9F%A6%80", "%F0%9F%91", ""] {
            let no = put(browser, &path("2", wrong), &ada);
            refused(&no, 400, ErrorCode::INVALID);
        }
        for (message, token) in [("9", &ada), ("4", &bob)] {
            let no = put(browser, &path(message, "%f0%9f%91%8d"), token);
            refused(&no, 404, ErrorCode::NOT_ALLOWED);
        }
        assert_eq!(ask(browser, "GET", &thumb, &ada).status, 405);
        let other = tokens(&sign_in(browser, "bob", FIRST)).access_token;
        // Each is an event for all, so there are not more of them than there may be messages.
        let mut last = 204;
        for _ in 0..40 {
            last = put(browser, &thumb, &bob).status;
            if last != 204 {
                break;
            }
        }
        assert_eq!(last, 429);
        let no = put(browser, &thumb, &other).status;
        assert_eq!(no, 429, "another session does not help");
        assert_eq!(put(browser, &thumb, &ada).status, 204, "ada did less");
    });
}

/// If the connection to the database breaks, perhaps it was done all the same. The gateway then
/// looks, and tells what is there.
#[test]
fn a_deletion_of_which_nobody_knows_is_looked_for() {
    in_database!("duydas_w_unknown", |config| {
        let server = Running::with(config, None, OPEN);
        let (channel, [_, bob], mut wires) = a_channel(config, &server);
        let database = &mut open(config);
        let mut other = open(config);
        let mut first = other.begin(Isolation::ReadCommitted).expect("begun");
        for sql in [
            "UPDATE channels SET last_sequence = 6 WHERE id = $1",
            "INSERT INTO events VALUES ($1, 4, 2), ($1, 5, 1), ($1, 6, 2)",
            "INSERT INTO deletions VALUES ($1, 4, 1), ($1, 6, 5)",
            // One that was written and deleted since.
            "INSERT INTO messages (channel_id, sequence, author_id, send_id, created_at, deleted_at,
                 deleted_by)
             SELECT $1::bigint, 5, author_id, repeat('09', 16)::uuid, now(), now(), author_id
             FROM messages WHERE channel_id = $1 AND sequence = 1",
        ] {
            first.execute(sql, &[channel.into()]).expect("written");
        }
        thread::scope(|scope| {
            let asked = scope.spawn(|| {
                let browser = &mut Browser::new(server.address);
                let path = format!("/v1/channels/{channel}/messages/2");
                ask(browser, "DELETE", &path, &bob).status
            });
            let waits = "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'";
            waiting(config, waits);
            let cut = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'";
            database.query(cut, &[]).expect("cut");
            assert_eq!(asked.join().expect("answered"), 503);
        });
        first.commit().expect("done");
        for wire in &mut wires {
            for event in [(4, 1), (5, 5), (6, 5)] {
                assert_eq!(deleted(wire), event);
            }
        }
    });
}

/// The client need not have noticed yet that the connection ends.
#[test]
fn a_piece_that_is_not_http_leaves_room_for_others() {
    in_database!("duydas_w_not_http", |config| {
        let server = Running::with(config, None, OPEN);
        let token = tokens(&sign_up(&mut Browser::new(server.address), "ada")).access_token;
        let begin = || {
            let mut socket = TcpStream::connect(server.address).expect("connected");
            let head = format!(
                "PUT /v1/files/1/pieces/0 HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\n\
                 Content-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\
                 Expect: 100-continue\r\n\r\n"
            );
            socket.write_all(head.as_bytes()).expect("sent");
            socket
        };
        let status = |socket: &mut TcpStream| {
            let mut start = [0; 12];
            socket.read_exact(&mut start).expect("an answer");
            String::from_utf8_lossy(&start[9..]).into_owned()
        };
        // As many as an address may have.
        let mut all: Vec<_> = (0..8).map(|_| begin()).collect();
        for socket in &mut all {
            assert_eq!(status(socket), "100");
        }
        assert_eq!(status(&mut begin()), "429");
        for socket in &mut all {
            socket.write_all(b"no length\r\n").expect("sent");
            // What is left of "100 Continue", and the start of the next one.
            let mut rest = [0; 13 + 12];
            socket.read_exact(&mut rest).expect("the answer to it");
            let rest = String::from_utf8_lossy(&rest).into_owned();
            assert!(rest.ends_with("HTTP/1.1 400"), "{rest:?}");
        }
        assert_eq!(status(&mut begin()), "100");
    });
}

#[test]
fn files_go_over_https() {
    in_database!("duydas_w_files", |config| {
        let server = Running::with(config, None, OPEN);
        let browser = &mut Browser::new(server.address);
        let ada = tokens(&sign_up(browser, "ada")).access_token;
        let bob = tokens(&sign_up(browser, "bob")).access_token;
        let ada_id = user_of(config, "ada");
        let content: Vec<u8> = (0..256 * 1024 + 9).map(|at| (at / 3) as u8).collect();
        let new = |id: u8, bytes: usize| NewFile {
            upload_id: vec![id; 16],
            name: "tatil.html".to_owned(),
            bytes: bytes as u64,
        };
        // Whoever is in no channel has nobody to send one to.
        let nobody = post(browser, "/v1/files", Some(&ada), &new(1, content.len()));
        refused(&nobody, 403, ErrorCode::NOT_ALLOWED);
        for name in ["ada", "bob"] {
            let user = user_of(config, name);
            store::create_channel(&mut open(config), user, "kendi").expect("a channel");
        }
        let begun = post(browser, "/v1/files", Some(&ada), &new(1, content.len()));
        assert_eq!(begun.status, 200);
        let upload = Upload::decode(&begun.body).expect("an upload");
        assert_eq!(upload.pieces, 0);

        let path = |number: usize| format!("/v1/files/{}/pieces/{number}", upload.file_id);
        let add = |browser: &mut Browser, token: &str, number, kind, piece: &[u8]| {
            let bearer = format!("Bearer {token}");
            let fields = [("Content-Type", kind), ("Authorization", &*bearer)];
            browser.say("PUT", &path(number), &fields, piece);
            browser.hear().expect("an answer")
        };
        let bytes = "application/octet-stream";
        let pieces: Vec<&[u8]> = content.chunks(256 * 1024).collect();
        let wrong = add(browser, &ada, 0, PROTOBUF.1, b"");
        refused(&wrong, 415, ErrorCode::INVALID);
        let early = add(browser, &ada, 1, bytes, pieces[1]);
        refused(&early, 400, ErrorCode::INVALID);
        refused(
            &add(browser, &bob, 0, bytes, pieces[0]),
            404,
            ErrorCode::NOT_ALLOWED,
        );
        for (number, piece) in pieces.iter().enumerate() {
            let done = add(browser, &ada, number, bytes, piece);
            assert_eq!((done.status, done.body.len()), (204, 0));
        }
        let again = post(browser, "/v1/files", Some(&ada), &new(1, content.len()));
        let again = Upload::decode(&again.body).expect("an upload");
        assert_eq!((again.file_id, again.pieces), (upload.file_id, 2));
        // Nothing longer than a piece is read.
        let mut other = Browser::new(server.address);
        let long = add(&mut other, &ada, 0, bytes, &content);
        assert_eq!(long.status, 413);

        let get =
            |browser: &mut Browser, number, token: &str| ask(browser, "GET", &path(number), token);
        refused(&get(browser, 0, &bob), 404, ErrorCode::NOT_ALLOWED);
        let database = &mut open(config);
        let channel = store::create_channel(database, ada_id, "genel").expect("a channel");
        store::add_member(database, channel, user_of(config, "bob")).expect("in");
        let draft = Draft {
            author: ada_id,
            channel,
            send_id: [1; 16],
            content: "",
            reply_to: None,
            files: &[upload.file_id.cast_signed()],
        };
        store::send(database, draft, 100).expect("sent");
        for (number, piece) in pieces.iter().enumerate() {
            let there = get(browser, number, &bob);
            assert_eq!(there.status, 200);
            assert!(there.body == *piece);
            // A browser that is led here does not show it, and nobody on the way keeps it.
            assert_eq!(there.field("content-type"), Some(bytes));
            assert_eq!(there.field("x-content-type-options"), Some("nosniff"));
            assert_eq!(there.field("cache-control"), Some("no-store"));
        }
        refused(&get(browser, 2, &bob), 404, ErrorCode::NOT_ALLOWED);
        let history = ask(
            browser,
            "GET",
            &format!("/v1/channels/{channel}/messages"),
            &bob,
        );
        let history = Messages::decode(&history.body).expect("messages").messages;
        let file = &history[0].files[0];
        assert_eq!(
            (file.id, &*file.name, file.bytes),
            (upload.file_id, "tatil.html", content.len() as u64)
        );
        manage::delete_message(database, ada_id, channel, 1).expect("deleted");
        refused(&get(browser, 0, &bob), 404, ErrorCode::NOT_ALLOWED);

        // What does not fit, and what makes no sense.
        let mut begin = |new: &NewFile| post(browser, "/v1/files", Some(&bob), new);
        refused(&begin(&new(1, (1 << 20) + 1)), 413, ErrorCode::TOO_LONG);
        let no_id = NewFile {
            upload_id: vec![1; 15],
            ..new(1, 1)
        };
        refused(&begin(&no_id), 400, ErrorCode::INVALID);
        let bad_name = NewFile {
            name: "a/b".to_owned(),
            ..new(1, 1)
        };
        refused(&begin(&bad_name), 400, ErrorCode::INVALID);
        for id in 1..=2 {
            assert_eq!(begin(&new(id, 1 << 20)).status, 200);
        }
        refused(&begin(&new(3, 1 << 20)), 409, ErrorCode::NO_ROOM);
        for id in 3..=20 {
            assert_eq!(begin(&new(id, 0)).status, 200, "{id}");
        }
        refused(&begin(&new(21, 0)), 409, ErrorCode::TOO_MANY);
        let last = Upload::decode(&begin(&new(20, 0)).body).expect("an upload");
        let last = format!("/v1/files/{}", last.file_id);
        let browser = &mut Browser::new(server.address);
        let no = ask(browser, "DELETE", &last, &ada);
        refused(&no, 404, ErrorCode::NOT_ALLOWED);
        assert_eq!(ask(browser, "DELETE", &last, &bob).status, 204);
        let mut begin = |new: &NewFile| post(browser, "/v1/files", Some(&bob), new);
        assert_eq!(begin(&new(21, 0)).status, 200);
        role::set(database, "everyone", Permissions::SEND_MESSAGES).expect("set");
        refused(&begin(&new(1, 0)), 403, ErrorCode::NOT_ALLOWED);
        let browser = &mut Browser::new(server.address);
        let piece = add(browser, &bob, 0, bytes, pieces[0]);
        refused(&piece, 403, ErrorCode::NOT_ALLOWED);
    });
}
