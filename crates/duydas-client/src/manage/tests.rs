use duydas_proto::Message;
use duydas_proto::requests::{Channels, Invites, Tokens};
use duydas_proto::v1::ErrorCode;

use super::*;
use crate::server::MOST_INVITES;
use crate::session::Memory;
use crate::stand_in::{Reply, StandIn, answer, refuse};

pub(crate) fn session(stand_in: &StandIn) -> Session {
    let password = Secret::new("correct horse battery".to_owned());
    let vault = Box::new(Memory::default());
    Session::sign_in(stand_in.server(), vault, "ada", &password, None, "laptop").expect("a session")
}

pub(crate) fn tokens() -> Reply {
    let tokens = Tokens {
        access_token: "duydas_a_1".to_owned(),
        refresh_token: "duydas_r_1".to_owned(),
        access_for_ms: 900_000,
    };
    answer(200, &tokens)
}

pub(crate) fn done() -> Reply {
    answer(204, &Channels::default())
}

#[test]
fn each_thing_is_asked_for_in_its_way() {
    let stand_in = StandIn::new(|before, asked| match (before, &*asked.line) {
        (0, _) => tokens(),
        (_, "GET /v1/me") => answer(
            200,
            &Me {
                user_id: 1,
                name: "ada".to_owned(),
                permissions: 3,
                ..Me::default()
            },
        ),
        (_, "POST /v1/channels") => answer(
            200,
            &Channel {
                id: 7,
                name: "Çay".to_owned(),
            },
        ),
        (_, "GET /v1/channels/7/members" | "GET /v1/roles/4/members") => {
            let member = Member {
                user_id: 9,
                name: "bob".to_owned(),
            };
            let members = vec![member];
            answer(200, &Members { members })
        }
        (_, "GET /v1/invites") => {
            let invites = vec![Invite {
                id: 5,
                holds: true,
                ..Invite::default()
            }];
            answer(200, &Invites { invites })
        }
        (_, "POST /v1/invites") => answer(
            200,
            &MadeInvite {
                id: 5,
                code: "duydas_i_1".to_owned(),
            },
        ),
        (_, "GET /v1/roles") => {
            let roles = vec![Role {
                id: 4,
                ..Role::default()
            }];
            answer(200, &Roles { roles })
        }
        (_, "POST /v1/roles") => answer(
            200,
            &Role {
                id: 4,
                ..Role::default()
            },
        ),
        _ => done(),
    });
    let mut session = session(&stand_in);
    let me = session.me().expect("me");
    assert_eq!((me.user_id, &*me.name, me.permissions), (1, "ada", 3));
    assert_eq!(session.create_channel("Çay").expect("made").id, 7);
    assert_eq!(session.members(7).expect("read")[0].user_id, 9);
    session.add_member(7, "bob").expect("added");
    session.remove_member(7, 9).expect("removed");
    assert_eq!(session.invites().expect("read")[0].id, 5);
    let (id, code) = session.create_invite(2, 30, &[7, 8]).expect("made");
    assert_eq!((id, code.text()), (5, "duydas_i_1"));
    session.remove_invite(5).expect("taken back");
    assert_eq!(session.roles().expect("read")[0].id, 4);
    let invite = Permissions::CREATE_INVITES;
    assert_eq!(session.create_role("Kapıcı", invite).expect("made").id, 4);
    session.change_role(4, "Kapıcı", invite).expect("changed");
    assert_eq!(session.role_members(4).expect("read")[0].name, "bob");
    session.give_role(4, "bob").expect("given");
    session.take_role(4, 9).expect("taken");
    session.remove_role(4).expect("removed");

    let asked = stand_in.asked.lock().expect("no panic");
    let lines: Vec<_> = asked[1..].iter().map(|asked| &*asked.line).collect();
    assert_eq!(
        lines,
        [
            "GET /v1/me",
            "POST /v1/channels",
            "GET /v1/channels/7/members",
            "POST /v1/channels/7/members",
            "DELETE /v1/channels/7/members/9",
            "GET /v1/invites",
            "POST /v1/invites",
            "DELETE /v1/invites/5",
            "GET /v1/roles",
            "POST /v1/roles",
            "PUT /v1/roles/4",
            "GET /v1/roles/4/members",
            "POST /v1/roles/4/members",
            "DELETE /v1/roles/4/members/9",
            "DELETE /v1/roles/4",
        ]
    );
    let body = |line: &str| {
        let asked = asked.iter().find(|asked| asked.line == line);
        &*asked.expect("it was asked").body
    };
    let channel = NewChannel::decode(body("POST /v1/channels")).expect("a body");
    assert_eq!(channel.name, "Çay");
    for path in ["POST /v1/channels/7/members", "POST /v1/roles/4/members"] {
        assert_eq!(NewMember::decode(body(path)).expect("a body").name, "bob");
    }
    let invite_body = NewInvite::decode(body("POST /v1/invites")).expect("a body");
    let channels: Vec<_> = invite_body.channels.iter().map(|c| c.id).collect();
    assert_eq!(
        (invite_body.accounts, invite_body.days, &*channels),
        (2, 30, &[7, 8][..])
    );
    for path in ["POST /v1/roles", "PUT /v1/roles/4"] {
        assert_eq!(
            NewRole::decode(body(path)).expect("a body"),
            new_role("Kapıcı", invite)
        );
    }
    assert!(asked[1..].iter().all(|asked| asked.token().is_some()));
}

/// The connection from before ends just as the request comes. What can be done twice goes out again
/// by itself, and what cannot has a connection of its own.
#[test]
fn only_what_can_be_done_twice_goes_out_twice() {
    type Ask = fn(&mut Session) -> Result<(), Error>;
    let cases: [(Ask, bool); 16] = [
        (|session| session.me().map(drop), true),
        (|session| session.members(7).map(drop), true),
        (|session| session.invites().map(drop), true),
        (|session| session.roles().map(drop), true),
        (|session| session.role_members(4).map(drop), true),
        (|session| session.add_member(7, "bob"), true),
        (|session| session.give_role(4, "bob"), true),
        (
            |session| session.change_role(4, "a", Permissions::empty()),
            true,
        ),
        (|session| session.remove_member(7, 9), false),
        (|session| session.remove_invite(5), false),
        (|session| session.take_role(4, 9), false),
        (|session| session.remove_role(4), false),
        (
            |session| {
                let [password, code] = ["one", "123456"].map(|it| Secret::new(it.to_owned()));
                session.remove_authenticator(&password, &code)
            },
            false,
        ),
        (|session| session.create_channel("a").map(drop), false),
        (|session| session.create_invite(1, 1, &[]).map(drop), false),
        (
            |session| {
                let made = session.create_role("a", Permissions::empty());
                made.map(drop)
            },
            false,
        ),
    ];
    for (n, (ask, twice)) in cases.into_iter().enumerate() {
        let stand_in = StandIn::new(|before, _| match before {
            0 => tokens(),
            1 => Reply::Last(Vec::new()),
            _ => done(),
        });
        let mut session = session(&stand_in);
        let result = ask(&mut session);
        let connections: Vec<_> = stand_in.lines().iter().map(|line| line.0).collect();
        if twice {
            result.expect("done");
            assert_eq!(connections, [0, 0, 1], "{n}");
        } else {
            assert!(matches!(result, Err(Error::NoAnswer)), "{n}: {result:?}");
            assert_eq!(connections, [0, 1], "{n}");
        }
    }
}

#[test]
fn what_no_server_says_is_not_taken() {
    let codes = ["", "two words", "çay", &"x".repeat(LONGEST_CODE + 1)];
    for code in codes.map(ToOwned::to_owned) {
        let made = MadeInvite {
            id: 5,
            code: code.clone(),
        };
        let stand_in = StandIn::new(move |before, _| match before {
            0 => tokens(),
            _ => answer(200, &made),
        });
        let made = session(&stand_in).create_invite(1, 1, &[]);
        assert!(matches!(made, Err(Error::NotDuydas(200))), "{code}");
    }
    let stand_in = StandIn::new(|before, _| match before {
        0 => tokens(),
        _ => answer(200, &Channel::default()),
    });
    let made = session(&stand_in).create_channel("a");
    assert!(matches!(made, Err(Error::NotDuydas(200))), "{made:?}");
    let stand_in = StandIn::new(|before, _| match before {
        0 => tokens(),
        1 => answer(200, &Channels::default()),
        _ => refuse(403, ErrorCode::NOT_ALLOWED, None),
    });
    let mut session = session(&stand_in);
    let odd = session.remove_role(4);
    assert!(matches!(odd, Err(Error::NotDuydas(200))), "{odd:?}");
    let no = session.roles();
    let refused = matches!(
        no,
        Err(Error::Refused {
            code: ErrorCode::NOT_ALLOWED,
            ..
        })
    );
    assert!(refused, "{no:?}");
}

/// An administrator sees them even if fifty people made as many as they can.
#[test]
fn a_long_list_of_invites_can_be_read() {
    let stand_in = StandIn::new(|before, _| match before {
        0 => tokens(),
        _ => {
            let channels = (1..=100).map(|n| ChannelId { id: u64::MAX - n });
            let invite = Invite {
                id: u64::MAX,
                made_by: "a".repeat(32),
                channels: channels.collect(),
                ..Invite::default()
            };
            let invites = vec![invite; 5000];
            answer(200, &Invites { invites })
        }
    });
    assert_eq!(session(&stand_in).invites().expect("read").len(), 5000);
}

/// Each takes two bytes on the way, and many times that in memory.
#[test]
fn a_list_of_too_many_invites_is_not_read() {
    for (count, is_read) in [(MOST_INVITES, true), (MOST_INVITES + 1, false)] {
        let stand_in = StandIn::new(move |before, _| match before {
            0 => tokens(),
            _ => {
                let invites = vec![Invite::default(); count];
                answer(200, &Invites { invites })
            }
        });
        assert_eq!(session(&stand_in).invites().is_ok(), is_read);
    }
}
