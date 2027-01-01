use std::net::Ipv6Addr;

use crate::v1::{
    Address, CallEnded, CallJoined, CallMember, CallState, ChannelGone, ChannelPosition,
    ClientFrame, ClientFrameKind, Error, ErrorCode, Event, EventKind, File, FileId, Hello,
    JoinCall, LeaveCall, MessageCreated, MessageSent, Ready, Renew, Resync, SendMessage,
    ServerFrame, ServerFrameKind, SetMuted,
};
use crate::{DecodeError, Message};

#[allow(unreachable_pub, reason = "generated as for a public module")]
mod shapes;

fn bytes(hex: &str) -> Vec<u8> {
    hex.replace(' ', "")
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair = str::from_utf8(pair).expect("ASCII");
            u8::from_str_radix(pair, 16).expect("hexadecimal")
        })
        .collect()
}

fn check<M: Message + PartialEq + std::fmt::Debug>(message: &M, hex: &str) {
    let expected = bytes(hex);
    assert_eq!(message.encode(), expected);
    assert_eq!(message.encoded_len(), expected.len());
    assert_eq!(M::decode(&expected).as_ref(), Ok(message));
}

fn client(kind: ClientFrameKind) -> ClientFrame {
    ClientFrame { kind: Some(kind) }
}

fn server(kind: ServerFrameKind) -> ServerFrame {
    ServerFrame { kind: Some(kind) }
}

/// The bytes are what Google's Protobuf (Python, 7.37.1) writes for the same messages.
#[test]
fn the_bytes_are_those_of_protobuf() {
    check(
        &client(ClientFrameKind::Hello(Hello {
            newest_version: 3,
            oldest_version: 2,
            client_version: "0.1.0".into(),
            positions: vec![
                ChannelPosition {
                    channel_id: 7,
                    sequence: 300,
                },
                ChannelPosition {
                    channel_id: u64::MAX,
                    sequence: 0,
                },
            ],
            log_id: vec![1, 2, 3],
        })),
        "0a24080310021a05302e312e302205080710ac02220b08ffffffffffffffffff012a03010203",
    );
    check(
        &client(ClientFrameKind::SendMessage(SendMessage {
            channel_id: 7,
            send_id: (0..16).collect(),
            content: "Merhaba, dünya 日本 🎉".into(),
            reply_to: 0,
            files: vec![FileId { id: 300 }, FileId { id: 1 }],
        })),
        "123a08071210000102030405060708090a0b0c0d0e0f1a1b4d6572686162612c2064c3bc6e796120e697a5e69c\
         ac20f09f8e892a0308ac022a020801",
    );
    check(
        &client(ClientFrameKind::Renew(Renew {
            access_token: "abc".into(),
        })),
        "1a050a03616263",
    );
    check(
        &client(ClientFrameKind::JoinCall(JoinCall {
            channel_id: 7,
            join_id: 300,
            ice_username: "abcd".into(),
            ice_password: "pw".into(),
            fingerprint: vec![1, 2, 3],
            muted: true,
            since_ms: 300,
        })),
        "2219080710ac021a0461626364220270772a03010203300138ac02",
    );
    let leave = LeaveCall { join_id: 300 };
    check(&client(ClientFrameKind::LeaveCall(leave)), "2a0308ac02");
    let muted = SetMuted { muted: true };
    check(&client(ClientFrameKind::SetMuted(muted)), "32020801");
    check(
        &server(ServerFrameKind::Ready(Ready {
            protocol_version: 3,
            server_version: "0.2.0".into(),
            user_id: 42,
            max_content_bytes: 8000,
            log_id: vec![1, 2, 3],
            max_file_bytes: 25 << 20,
            max_in_call: 25,
        })),
        "0a1a08031205302e322e30182a20c03e2a03010203308080c00c3819",
    );
    // A message without anything in it still says which one it is.
    check(&server(ServerFrameKind::Ready(Ready::default())), "0a00");
    check(
        &server(ServerFrameKind::MessageSent(MessageSent {
            send_id: (0..16).collect(),
            channel_id: 7,
            sequence: 301,
            created_at_ms: 1_797_926_400_123,
        })),
        "1a1e0a10000102030405060708090a0b0c0d0e0f100718ad0220fbe08ee6a934",
    );
    check(
        &server(ServerFrameKind::Resync(Resync {
            channel_id: 7,
            sequence: 5000,
        })),
        "22050807108827",
    );
    check(
        &server(ServerFrameKind::ChannelGone(ChannelGone { channel_id: 7 })),
        "2a020807",
    );
    check(
        &server(ServerFrameKind::Event(Event {
            channel_id: 7,
            sequence: 301,
            kind: Some(EventKind::MessageCreated(MessageCreated {
                author_id: 42,
                created_at_ms: 1_797_926_400_123,
                content: "selam".into(),
                send_id: (0..16).collect(),
                author_name: "ada".into(),
                reply_to: 0,
                files: vec![File {
                    id: 9,
                    name: "a.png".into(),
                    bytes: 300,
                }],
            })),
        })),
        "123c080710ad021a35082a10fbe08ee6a9341a0573656c616d2210000102030405060708090a0b0c0d0e0f\
         2a036164613a0c08091205612e706e6718ac02",
    );
    check(
        &server(ServerFrameKind::CallJoined(CallJoined {
            join_id: 300,
            ssrc: 0xDEAD_BEEF,
            ice_username: "abcd".into(),
            ice_password: "pw".into(),
            fingerprint: vec![1, 2, 3],
            addresses: vec![
                Address {
                    ip: vec![192, 0, 2, 1],
                    port: 3478,
                },
                Address {
                    ip: Ipv6Addr::LOCALHOST.octets().to_vec(),
                    port: 1,
                },
            ],
            ticket: "tick".into(),
        })),
        "3a3f08ac0210effdb6f50d1a0461626364220270772a0301020332090a04c000020110961b32140a\
         10000000000000000000000000000000011001\
         3a047469636b",
    );
    let muted = CallMember {
        user_id: 42,
        name: "ada".into(),
        ssrc: 0xDEAD_BEEF,
        muted: true,
        may_speak: true,
    };
    let silent = CallMember {
        user_id: 43,
        name: "bob".into(),
        ssrc: 5,
        muted: false,
        may_speak: false,
    };
    check(
        &server(ServerFrameKind::CallState(CallState {
            channel_id: 7,
            members: vec![muted, silent],
        })),
        "4a2008071211082a120361646118effdb6f50d200128011209082b1203626f621805",
    );
    // An optional field is there even with the value that would otherwise be left out.
    check(
        &server(ServerFrameKind::CallEnded(CallEnded {
            join_id: 300,
            code: ErrorCode::CALL_LOST,
            retry_after_ms: Some(0),
        })),
        "420708ac0210151800",
    );
    check(
        &server(ServerFrameKind::Error(Error {
            code: ErrorCode::RATE_LIMITED,
            send_id: Some(Vec::new()),
            retry_after_ms: Some(0),
        })),
        "3206080512001800",
    );
    check(
        &server(ServerFrameKind::Error(Error {
            code: ErrorCode(-1),
            ..Error::default()
        })),
        "320b08ffffffffffffffffff01",
    );
    check(&ServerFrame::default(), "");
}

/// As above, for what the schema does not use yet.
#[test]
fn every_shape_the_generator_makes_is_written_and_read() {
    use shapes::{Choice, ChoiceOne, ChoiceValue, Color, Many, Nothing, Single};
    check(
        &Many {
            flag: true,
            value: 1,
            max_value: 2,
            number: "3".into(),
            out: vec![4],
            color: Color::DARK_RED,
            len: Some(Single { id: 5 }),
            may_flag: Some(false),
            may_small: Some(0),
            may_large: Some(0),
            may_text: Some(String::new()),
            may_bytes: Some(Vec::new()),
            may_color: Some(Color::UNSPECIFIED),
            may_single: Some(Single::default()),
            texts: vec![String::new(), "a".into()],
            blobs: vec![Vec::new(), vec![b'b']],
            nothings: vec![Nothing {}; 2],
        },
        "0801100118022201332a010430ffffffff073a0208054000480050005a006200680072007a007a016182010082\
         010162faffffff0f00faffffff0f00",
    );
    check(&Many::default(), "");
    // A member of a oneof is written with the value that would otherwise be left out.
    for (one, hex) in [
        (ChoiceOne::Flag(false), "0800"),
        (ChoiceOne::Small(0), "1000"),
        (ChoiceOne::Large(0), "1800"),
        (ChoiceOne::Text(String::new()), "2200"),
        (ChoiceOne::Blob(Vec::new()), "2a00"),
        (ChoiceOne::Color(Color::UNSPECIFIED), "3000"),
        (ChoiceOne::Single(Single::default()), "3a00"),
        (ChoiceOne::None(Nothing {}), "4200"),
    ] {
        let choice = Choice {
            before: "b".into(),
            hidden: vec![b'h'],
            one: Some(one),
            value: Some(ChoiceValue::Number(0)),
        };
        // The two fields come first in the schema, and so here; Protobuf goes by the number.
        // Readers take any order.
        check(&choice, &format!("4a016252 0168{hex}5800"));
        let sorted = Choice::decode(&bytes(&format!("{hex}4a0162520168 5800")));
        assert_eq!(sorted, Ok(choice));
    }
}

#[test]
fn what_a_newer_peer_adds_is_left_out() {
    // Fields 9 to 12 of every type, in the message and in the one within it.
    let unknown = "48ff01 510102030405060708 5a03616263 6501020304".replace(' ', "");
    let resync = Resync {
        channel_id: 3,
        sequence: 4,
    };
    let inner = format!("{unknown}0803{unknown}1004{unknown}");
    let frame = format!("{unknown}22{:02x}{inner}{unknown}", inner.len() / 2);
    assert_eq!(
        ServerFrame::decode(&bytes(&frame)),
        Ok(server(ServerFrameKind::Resync(resync)))
    );
    // A kind of frame it does not know.
    let frame = ServerFrame::decode(&bytes("7a020801"));
    assert_eq!(frame, Ok(ServerFrame::default()));
    // A kind of event it does not know still has its place in the channel.
    let event = Event::decode(&bytes("080710ad027a020801")).expect("an event");
    assert_eq!(
        (event.channel_id, event.sequence, event.kind),
        (7, 301, None)
    );
    let error = Error::decode(&bytes("0863")).expect("an error");
    assert_eq!(error.code, ErrorCode(99));
    assert_eq!(format!("{:?}", error.code), "ErrorCode(99)");
    // A field that now has another type is one it does not know.
    let resync = Resync::decode(&bytes("0a01611004")).expect("a resync");
    assert_eq!((resync.channel_id, resync.sequence), (0, 4));
}

#[test]
fn a_field_that_comes_twice_is_as_protobuf_has_it() {
    let resync = Resync::decode(&bytes("080108021005")).expect("a resync");
    assert_eq!((resync.channel_id, resync.sequence), (2, 5));
    // The same member of a oneof again adds to the first; another one takes its place.
    let twice = ServerFrame::decode(&bytes("220208012202100222020803")).expect("a frame");
    let resync = Resync {
        channel_id: 3,
        sequence: 2,
    };
    assert_eq!(twice, server(ServerFrameKind::Resync(resync)));
    let other = ServerFrame::decode(&bytes(
        "220208010a021801220210 02".replace(' ', "").as_str(),
    ));
    let resync = Resync {
        channel_id: 0,
        sequence: 2,
    };
    assert_eq!(other, Ok(server(ServerFrameKind::Resync(resync))));
}

#[test]
fn numbers_are_read_as_protobuf_reads_them() {
    // Longer than it has to be: a number to ten bytes, a tag and a length to five.
    for hex in ["0881808000", "0881808080808080808000", "888080800001"] {
        let resync = Resync::decode(&bytes(hex)).expect("a resync");
        assert_eq!(resync.channel_id, 1, "{hex}");
    }
    let hello = Hello::decode(&bytes("1a818080800061")).expect("a hello");
    assert_eq!(hello.client_version, "a");
    // Every number but 0 is true.
    for (hex, flag) in [("0800", false), ("0802", true), ("08808002", true)] {
        let many = shapes::Many::decode(&bytes(hex)).expect("a message");
        assert_eq!(many.flag, flag, "{hex}");
    }
    // The upper bits of an uint32 are dropped.
    let hello = Hello::decode(&bytes("0881808080f0ffffffff01")).expect("a hello");
    assert_eq!(hello.newest_version, 1);
    for shift in 0..64 {
        for channel_id in [1_u64 << shift, (1 << shift) - 1, u64::MAX >> shift] {
            let resync = Resync {
                channel_id,
                sequence: 1,
            };
            let written = resync.encode();
            assert_eq!(written.len(), resync.encoded_len());
            assert_eq!(Resync::decode(&written), Ok(resync));
        }
    }
}

#[test]
fn long_texts_arrive_whole() {
    for len in [127, 128, 255, 256, 300, 16_383, 16_384, 70_000] {
        let frame = client(ClientFrameKind::SendMessage(SendMessage {
            content: "ş".repeat(len),
            ..SendMessage::default()
        }));
        let written = frame.encode();
        assert_eq!(written.len(), frame.encoded_len());
        assert!(ClientFrame::decode(&written) == Ok(frame), "{len}");
        assert_eq!(
            ClientFrame::decode(&written[..written.len() - 1]),
            Err(DecodeError::Truncated)
        );
    }
}

#[test]
fn what_is_no_message_is_refused() {
    for (hex, error) in [
        // More than 64 bits, and more than ten bytes.
        ("08ffffffffffffffffff02", DecodeError::Number),
        ("0880808080808080808080 01", DecodeError::Number),
        // A tag and a length of more than five bytes.
        ("888080808000 01", DecodeError::Number),
        ("1a8180808080 0061", DecodeError::Number),
        ("0affffffffffffffffff01", DecodeError::Number),
        // The number 0, one of more than 29 bits, groups, and types that do not exist.
        ("0001", DecodeError::Field),
        ("808080801001", DecodeError::Field),
        ("888080801001", DecodeError::Field),
        ("0b0c", DecodeError::Field),
        ("0c", DecodeError::Field),
        ("0e", DecodeError::Field),
        ("0f", DecodeError::Field),
        // Lengths beyond the end, up to the largest there is.
        ("0a01", DecodeError::Truncated),
        ("0affffffff7f", DecodeError::Truncated),
        ("5901020304050607", DecodeError::Truncated),
        ("5d010203", DecodeError::Truncated),
        ("08", DecodeError::Truncated),
        ("0880", DecodeError::Truncated),
        ("80", DecodeError::Truncated),
        // Half a character, and half of a surrogate pair.
        ("1a01c3", DecodeError::Text),
        ("1a03eda080", DecodeError::Text),
    ] {
        assert_eq!(Hello::decode(&bytes(hex)), Err(error), "{hex}");
    }
    // Also within another message.
    let inner = ClientFrame::decode(&bytes("0a021205"));
    assert_eq!(inner, Err(DecodeError::Truncated));
}

#[test]
fn every_cut_and_every_changed_byte_is_survived() {
    let whole = bytes(
        "123108071210000102030405060708090a0b0c0d0e0f1a1b4d6572686162612c2064c3bc6e796120e697a5e69c\
         ac20f09f8e89",
    );
    for end in 1..whole.len() {
        assert!(ClientFrame::decode(&whole[..end]).is_err(), "{end}");
    }
    for at in 0..whole.len() {
        for byte in 0..=255 {
            let mut changed = whole.clone();
            changed[at] = byte;
            if let Ok(frame) = ClientFrame::decode(&changed) {
                let again = frame.encode();
                assert_eq!(again.len(), frame.encoded_len());
                assert_eq!(ClientFrame::decode(&again), Ok(frame));
            }
        }
    }
}

#[test]
fn what_users_write_stays_out_of_debug_output() {
    let access_token = "abc".into();
    let shown = format!(
        "{:?}",
        client(ClientFrameKind::Renew(Renew { access_token }))
    );
    assert!(shown.contains("Renew") && !shown.contains("abc"), "{shown}");
    let send = SendMessage {
        channel_id: 7,
        send_id: vec![1],
        content: "sır".into(),
        reply_to: 6,
        files: vec![FileId { id: 7 }],
    };
    let shown = format!("{:?}", client(ClientFrameKind::SendMessage(send)));
    assert_eq!(
        shown,
        "ClientFrame { kind: Some(SendMessage(SendMessage { channel_id: 7, send_id: [1], \
         content: <4 bytes>, reply_to: 6, files: [FileId { id: 7 }] })) }"
    );
    let created = MessageCreated {
        content: "sır".into(),
        files: vec![File {
            name: "sır".into(),
            ..File::default()
        }],
        ..MessageCreated::default()
    };
    assert!(!format!("{created:?}").contains("sır"));
    assert_eq!(format!("{:?}", ErrorCode::NOT_ALLOWED), "NOT_ALLOWED");
}

#[test]
fn a_list_is_counted_before_it_is_read() {
    // Two empty entries of list 1, a number, and one entry of list 2.
    let bytes = [0x0A, 0, 0x0A, 0, 0x18, 5, 0x12, 1, b'x'];
    assert_eq!(crate::count(&bytes, 1), 2);
    assert_eq!(crate::count(&bytes, 2), 1);
    assert_eq!(crate::count(&[], 1), 0);
    // The last entry ends in the middle.
    assert_eq!(crate::count(&[0x0A, 0, 0x0A, 9], 1), 1);
}
