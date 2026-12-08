//! The client against scripted bytes, and against a real bus (`dbus-daemon`) with a portal
//! played by the client itself. `DUYDAS_REQUIRE_DBUS` makes a missing `dbus-daemon` a failure.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::thread;

use super::*;

/// What a program that owns a name needs and the app does not.
impl Connection {
    pub(crate) fn own(&mut self, name: &str) {
        let body = Body::default().str(name).u32(0);
        let serial = self.call(BUS, "RequestName", &body).expect("sent");
        let reply = self.reply(serial);
        assert_eq!(reply.kind, METHOD_RETURN, "{reply:?}");
    }

    pub(crate) fn reply(&mut self, serial: u32) -> Message {
        loop {
            let message = self.receive().expect("a message");
            if message.reply_to == Some(serial) {
                return message;
            }
        }
    }

    /// The next call from another program.
    pub(crate) fn serve(&mut self) -> Message {
        loop {
            let message = self.receive().expect("a message");
            if message.kind == METHOD_CALL {
                return message;
            }
        }
    }

    pub(crate) fn answer(&mut self, call: &Message, result: Result<&Body, &str>) {
        let sender = call.sender.as_deref().expect("a sender");
        let mut fields = vec![
            (FIELD_REPLY_SERIAL, Field::U32(call.serial)),
            (FIELD_DESTINATION, Field::Str(sender)),
        ];
        let sent = match result {
            Ok(body) => self.send(METHOD_RETURN, 0, &fields, body),
            Err(name) => {
                fields.push((FIELD_ERROR_NAME, Field::Str(name)));
                self.send(ERROR, 0, &fields, &Body::default())
            }
        };
        sent.expect("answered");
    }

    pub(crate) fn emit(&mut self, path: &str, interface: &str, member: &str, body: &Body) {
        let fields = [
            (FIELD_PATH, Field::Path(path)),
            (FIELD_INTERFACE, Field::Str(interface)),
            (FIELD_MEMBER, Field::Str(member)),
        ];
        self.send(SIGNAL, 0, &fields, body).expect("emitted");
    }
}

/// A bus of the test's own, gone with it.
#[derive(Debug)]
pub(crate) struct Bus {
    daemon: Child,
    pub(crate) address: String,
}

impl Bus {
    /// None without `dbus-daemon`.
    pub(crate) fn start() -> Option<Self> {
        let daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn();
        let mut daemon = match daemon {
            Ok(daemon) => daemon,
            Err(error) => {
                let required = std::env::var_os("DUYDAS_REQUIRE_DBUS").is_some();
                assert!(!required, "dbus-daemon: {error}");
                return None;
            }
        };
        let out = daemon.stdout.take().expect("piped");
        let mut address = String::new();
        BufReader::new(out)
            .read_line(&mut address)
            .expect("an address");
        let address = address.trim_end().to_owned();
        Some(Self { daemon, address })
    }

    pub(crate) fn connect(&self) -> Connection {
        Connection::open(connect(&self.address).expect("connected")).expect("joined")
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn parse(bytes: &[u8]) -> Option<Message> {
    let start = Start::parse(bytes.get(..16)?)?;
    Message::parse(&start, bytes)
}

fn signal() -> Vec<u8> {
    let fields = [
        (FIELD_PATH, Field::Path("/a")),
        (FIELD_INTERFACE, Field::Str("a.b")),
        (FIELD_MEMBER, Field::Str("Changed")),
        (FIELD_SENDER, Field::Str(":1.5")),
    ];
    let body = Body::default().str("name").str("ğ").variant(2, 7);
    encode(SIGNAL, 0, 9, &fields, &body).expect("encoded")
}

#[test]
fn messages_survive_the_round_trip() {
    let message = parse(&signal()).expect("parsed");
    assert!(message.is_signal("a.b", "Changed"));
    assert!(!message.is_signal("a.b", "Other"));
    assert_eq!(message.sender.as_deref(), Some(":1.5"));
    assert_eq!(message.serial, 9);
    assert!(message.body("ss").is_none(), "other types");
    let mut body = message.body("ssv").expect("its types");
    assert_eq!(body.str(), Some("name"));
    assert_eq!(body.str(), Some("ğ"));
    assert_eq!(body.variant_u32(), Some(7));
    assert_eq!(body.u32(), None, "nothing left");
}

#[test]
fn the_wire_format_is_the_specification_s() {
    let mut expected = vec![b'l', 1, 0, 1, 10, 0, 0, 0, 3, 0, 0, 0, 61, 0, 0, 0];
    expected.extend(b"\x01\x01o\0\x02\0\0\0/a\0\0\0\0\0\0");
    expected.extend(b"\x02\x01s\0\x03\0\0\0b.c\0\0\0\0\0");
    expected.extend(b"\x03\x01s\0\x01\0\0\0M\0\0\0\0\0\0\0");
    expected.extend(b"\x06\x01s\0\x01\0\0\0d\0\0\0\0\0\0\0");
    expected.extend(b"\x08\x01g\0\x01s\0");
    let length = u8::try_from(expected.len() - 16).expect("short");
    expected[12] = length;
    expected.resize(expected.len().next_multiple_of(8), 0);
    expected.extend(b"\x05\0\0\0hello\0");
    let target = Target {
        name: "d",
        path: "/a",
        interface: "b.c",
    };
    let body = Body::default().str("hello");
    let bytes = encode(METHOD_CALL, 0, 3, &call_fields(target, "M"), &body);
    assert_eq!(bytes.expect("encoded"), expected);
}

#[test]
fn big_endian_messages_are_read() {
    let mut bytes = vec![b'B', SIGNAL, 0, 1];
    bytes.extend(8_u32.to_be_bytes());
    bytes.extend(1_u32.to_be_bytes());
    bytes.extend(7_u32.to_be_bytes());
    bytes.extend(b"\x08\x01g\0\x01v\0\0");
    bytes.extend(b"\x01u\0\0");
    bytes.extend(0x0102_u32.to_be_bytes());
    let message = parse(&bytes).expect("parsed");
    assert_eq!(
        message.body("v").and_then(|mut b| b.variant_u32()),
        Some(0x0102)
    );
}

#[test]
fn broken_messages_are_refused() {
    let good = signal();
    assert!(parse(&good).is_some());
    for end in 0..good.len() {
        let _ = parse(&good[..end]).is_none_or(|_| panic!("cut at {end}"));
    }
    // Whatever one byte becomes, reading ends without a panic.
    for at in 0..good.len() {
        for value in [0, 1, 0x7f, 0x80, 0xff] {
            let mut bytes = good.clone();
            bytes[at] = value;
            if let Some(message) = parse(&bytes)
                && let Some(mut body) = message.body("ssv")
            {
                let _ = (body.str(), body.str(), body.variant_u32());
            }
        }
    }
    let mut huge = good;
    huge[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Start::parse(&huge[..16]).is_none(), "too long");
    let deep = Body::default().variant(MAX_NESTING + 1, 1);
    let mut reader = Reader {
        data: &deep.data,
        at: 0,
        big_endian: false,
    };
    assert_eq!(reader.variant_u32(), None);
}

#[test]
fn addresses_unescape() {
    assert_eq!(unescape("/run/a%20b%2c"), Some(b"/run/a b,".to_vec()));
    assert_eq!(unescape("%2"), None);
    assert_eq!(unescape("%zz"), None);
    assert!(connect("tcp:host=localhost").is_err());
    assert!(connect("").is_err());
    assert!(connect("unix:path=/nonexistent;unix:abstract=duydas-nothing,guid=0").is_err());
}

#[test]
fn a_bus_that_refuses_is_left() {
    for answer in [
        &b"REJECTED EXTERNAL\r\n"[..],
        &[b'x'; MAX_LINE + 1],
        b"DATA\r\n",
    ] {
        let (ours, mut theirs) = UnixStream::pair().expect("a pair");
        let answer = answer.to_vec();
        let server = thread::spawn(move || {
            let _ = theirs.write_all(&answer);
        });
        assert!(Connection::open(ours).is_err());
        server.join().expect("served");
    }
}

#[test]
fn programs_on_a_real_bus_talk() {
    let Some(bus) = Bus::start() else {
        return;
    };
    let mut server = bus.connect();
    server.own("io.duydas.Test");
    let mut client = bus.connect();
    let rule = "type='signal',interface='io.duydas.Test'";
    client
        .notify(BUS, "AddMatch", &Body::default().str(rule))
        .expect("sent");
    let target = Target {
        name: "io.duydas.Test",
        path: "/io/duydas/Test",
        interface: "io.duydas.Test",
    };
    let serial = client
        .call(target, "Get", &Body::default().str("x"))
        .expect("sent");
    let call = server.serve();
    assert_eq!(call.member.as_deref(), Some("Get"));
    assert_eq!(call.body("s").and_then(|mut b| b.str()), Some("x"));
    server.answer(&call, Ok(&Body::default().variant(1, 42)));
    let reply = client.reply(serial);
    assert_eq!(reply.body("v").and_then(|mut b| b.variant_u32()), Some(42));

    let serial = client
        .call(target, "Missing", &Body::default())
        .expect("sent");
    let call = server.serve();
    server.answer(&call, Err("io.duydas.Error"));
    let reply = client.reply(serial);
    assert_eq!(
        (reply.kind, reply.error.as_deref()),
        (ERROR, Some("io.duydas.Error"))
    );

    server.emit(
        target.path,
        target.interface,
        "Changed",
        &Body::default().str("y"),
    );
    let signal = loop {
        let message = client.receive().expect("a message");
        if message.is_signal(target.interface, "Changed") {
            break message;
        }
    };
    assert_eq!(signal.body("s").and_then(|mut b| b.str()), Some("y"));
}
