use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use duydas_core::PIECE_BYTES;
use duydas_proto::requests::Tokens;

use super::*;
use crate::secret::Secret;
use crate::session::Memory;
use crate::stand_in::{Asked, Reply, StandIn, answer, refuse, written};

const PIECE: usize = PIECE_BYTES as usize;

/// A folder of the test's own.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("duydas-download-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).expect("a folder");
        Self(path)
    }

    fn names(&self) -> Vec<String> {
        let there = fs::read_dir(&self.0).expect("a folder");
        let names = there.map(|entry| entry.expect("an entry").file_name());
        let mut names: Vec<_> = names.map(|n| n.into_string().expect("text")).collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn content(bytes: usize) -> Vec<u8> {
    (0..bytes)
        .map(|at| (at * 7 / 5 + at / PIECE) as u8)
        .collect()
}

fn file(name: &str, bytes: usize) -> v1::File {
    v1::File {
        id: 5,
        name: name.to_owned(),
        bytes: bytes as u64,
    }
}

/// A server that gives the pieces of a file, but for what `reply` says.
fn server(
    bytes: usize,
    reply: impl Fn(&Asked, usize) -> Option<Reply> + Send + Sync + 'static,
) -> StandIn {
    let content = content(bytes);
    StandIn::new(move |before, asked| {
        let Some(number) = asked.line.strip_prefix("GET /v1/files/5/pieces/") else {
            let tokens = Tokens {
                access_token: format!("duydas_a_{before}"),
                refresh_token: format!("duydas_r_{before}"),
                access_for_ms: 15 * 60 * 1000,
            };
            return answer(200, &tokens);
        };
        let number: usize = number.parse().expect("a number");
        reply(asked, number).unwrap_or_else(|| {
            let piece = content.chunks(PIECE).nth(number).expect("a piece");
            Reply::Say(written(200, "application/octet-stream", "", piece))
        })
    })
}

fn session(stand_in: &StandIn) -> Arc<Mutex<Session>> {
    let (password, vault) = (Secret::new("x".to_owned()), Box::new(Memory::default()));
    let session = Session::sign_in(stand_in.server(), vault, "ada", &password, None, "laptop");
    Arc::new(Mutex::new(session.expect("a session")))
}

fn save(stand_in: &StandIn, folder: &Path, file: &v1::File) -> Result<PathBuf, SaveError> {
    let interrupt = Interrupt::new();
    download(&session(stand_in), &interrupt, file, folder, &mut |_| {})
}

#[test]
fn a_file_is_saved_as_it_was_sent() {
    let bytes = 2 * PIECE + 5;
    let stand_in = server(bytes, |_, _| None);
    let folder = Folder::new();
    // A folder that is not there yet is made.
    let inner = folder.0.join("İndirilenler");
    let mut there = Vec::new();
    let interrupt = Interrupt::new();
    let file = file("tatil 日本.png", bytes);
    let mut progress = |bytes| there.push(bytes);
    let saved = download(
        &session(&stand_in),
        &interrupt,
        &file,
        &inner,
        &mut progress,
    );
    let saved = saved.expect("saved");
    assert_eq!(saved, inner.join("tatil 日本.png"));
    assert!(fs::read(&saved).expect("there") == content(bytes));
    assert_eq!(there, [PIECE as u64, 2 * PIECE as u64, bytes as u64]);
    let all = Folder(inner);
    assert_eq!(all.names(), ["tatil 日本.png"]);
    // The session's connection stays free for others.
    let connections: Vec<_> = stand_in.lines().iter().map(|line| line.0).collect();
    assert_eq!(connections, [0, 1, 1, 1]);
}

#[test]
fn nothing_that_is_there_is_changed() {
    let stand_in = server(3, |_, _| None);
    let folder = Folder::new();
    fs::write(folder.0.join("a.txt"), "own").expect("written");
    fs::create_dir(folder.0.join("a (1).txt")).expect("made");
    fs::write(folder.0.join("a.txt.part"), "own").expect("written");
    let saved = save(&stand_in, &folder.0, &file("a.txt", 3)).expect("saved");
    assert_eq!(saved, folder.0.join("a (2).txt"));
    for own in ["a.txt", "a.txt.part"] {
        assert_eq!(fs::read(folder.0.join(own)).expect("there"), b"own");
    }
    assert_eq!(folder.names().len(), 4);
}

#[test]
fn an_empty_file_asks_for_nothing() {
    let stand_in = server(0, |_, _| panic!("there are no pieces"));
    let folder = Folder::new();
    let saved = save(&stand_in, &folder.0, &file("a", 0)).expect("saved");
    assert_eq!(fs::read(saved).expect("there"), b"");
}

/// A connection that breaks and a server that is busy are tried again, but not for ever.
#[test]
fn a_break_is_no_end() {
    for (breaks, is_saved) in [(5, true), (6, false)] {
        let came = AtomicU64::new(0);
        let stand_in = server(2 * PIECE, move |_, number| {
            let came = match number {
                1 => came.fetch_add(1, Ordering::Relaxed),
                _ => return None,
            };
            (came < breaks).then(|| match came % 3 {
                0 => refuse(500, ErrorCode::INTERNAL, None),
                // It cannot have the user wait for an hour.
                1 => refuse(429, ErrorCode::RATE_LIMITED, Some(3_600_000)),
                _ => Reply::Cut(b"HTTP/1.1 200 x\r\ncontent-le".to_vec()),
            })
        });
        let folder = Folder::new();
        let saved = save(&stand_in, &folder.0, &file("a", 2 * PIECE));
        assert_eq!(saved.is_ok(), is_saved, "{saved:?}");
        assert_eq!(folder.names().len(), usize::from(is_saved));
    }
}

#[test]
fn nothing_is_left_of_what_does_not_come() {
    type Answer = fn() -> Reply;
    let answers: [(Answer, &str); 4] = [
        (|| refuse(404, ErrorCode::NOT_ALLOWED, None), "Refused"),
        // Not the length that the piece has to have.
        (
            || Reply::Say(written(200, "application/octet-stream", "", b"x")),
            "NotDuydas",
        ),
        (
            || Reply::Say(written(200, "application/x-protobuf", "", b"")),
            "NotDuydas",
        ),
        (
            || Reply::Say(written(200, "text/html", "", &content(PIECE))),
            "NotDuydas",
        ),
    ];
    for (reply, why) in answers {
        let stand_in = server(2 * PIECE, move |_, number| (number == 1).then(reply));
        let folder = Folder::new();
        let not = save(&stand_in, &folder.0, &file("a", 2 * PIECE)).expect_err("not saved");
        let SaveError::Asked(error) = not else {
            panic!("{not:?}");
        };
        assert!(format!("{error:?}").contains(why), "{error:?}");
        assert!(folder.names().is_empty(), "{:?}", folder.names());
        // It is asked for once, as the answer would be the same.
        assert_eq!(stand_in.lines().len(), 3);
    }
    // Where it cannot be written.
    let (stand_in, folder) = (server(1, |_, _| None), Folder::new());
    let is_a_file = folder.0.join("x");
    fs::write(&is_a_file, "own").expect("written");
    let not = save(&stand_in, &is_a_file, &file("a", 1));
    assert!(matches!(not, Err(SaveError::Disk(_))), "{not:?}");
}

/// As a virus scanner may do, but this one does not let go.
#[cfg(windows)]
#[test]
fn a_name_that_was_taken_in_vain_is_given_back() {
    use std::os::windows::fs::OpenOptionsExt;
    const READ_AND_WRITE: u32 = 1 | 2;
    let stand_in = server(3, |_, _| None);
    let folder = Folder::new();
    let part = folder.0.join("a.txt.part");
    let mut holds = None;
    let mut open = |_| {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(READ_AND_WRITE)
            .open(&part);
        holds = Some(file.expect("it is there"));
    };
    let interrupt = Interrupt::new();
    let session = session(&stand_in);
    let not = download(
        &session,
        &interrupt,
        &file("a.txt", 3),
        &folder.0,
        &mut open,
    );
    assert!(matches!(not, Err(SaveError::Disk(_))), "{not:?}");
    assert_eq!(folder.names(), ["a.txt.part"]);
    drop(holds);
}

#[test]
fn whoever_saves_can_stop() {
    let interrupt = Interrupt::new();
    let stops = interrupt.clone();
    let stand_in = server(3 * PIECE, move |_, number| {
        (number == 1).then(|| {
            stops.stop();
            Reply::Nothing
        })
    });
    let folder = Folder::new();
    let (start, file) = (Instant::now(), file("a", 3 * PIECE));
    let saved = download(
        &session(&stand_in),
        &interrupt,
        &file,
        &folder.0,
        &mut |_| {},
    );
    assert!(matches!(saved, Err(SaveError::Stopped)), "{saved:?}");
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(folder.names().is_empty());
}

#[test]
fn a_new_token_is_asked_for_once() {
    let stand_in = server(PIECE, |asked, _| {
        let is_old = asked.token() == Some("duydas_a_0");
        is_old.then(|| refuse(401, ErrorCode::UNAUTHORIZED, None))
    });
    let folder = Folder::new();
    save(&stand_in, &folder.0, &file("a", PIECE)).expect("saved");
    assert_eq!(stand_in.lines().len(), 4);

    let stand_in = server(PIECE, |_, _| {
        Some(refuse(401, ErrorCode::UNAUTHORIZED, None))
    });
    let not = save(&stand_in, &folder.0, &file("b", PIECE));
    assert!(matches!(not, Err(SaveError::Asked(_))), "{not:?}");
    // The second one may have run out before it came, but not one after the other.
    assert_eq!(stand_in.lines().len(), 6);
}

/// Neither for a new token nor for whoever has the session.
#[test]
fn a_stop_does_not_wait_for_the_session() {
    for is_taken in [false, true] {
        let stand_in = StandIn::new(|before, _| match before {
            0 => answer(
                200,
                &Tokens {
                    access_token: "duydas_a_0".to_owned(),
                    refresh_token: "duydas_r_0".to_owned(),
                    // It has run out already.
                    access_for_ms: 1,
                },
            ),
            _ => Reply::Nothing,
        });
        let (session, folder) = (session(&stand_in), Folder::new());
        let taken = is_taken.then(|| session.lock().expect("no panic"));
        let (interrupt, file) = (Interrupt::new(), file("a", 1));
        let start = Instant::now();
        std::thread::scope(|scope| {
            let saved =
                scope.spawn(|| download(&session, &interrupt, &file, &folder.0, &mut |_| {}));
            while !is_taken && stand_in.lines().len() < 2 {
                std::thread::sleep(Duration::from_millis(1));
            }
            interrupt.stop();
            let saved = saved.join().expect("no panic");
            assert!(matches!(saved, Err(SaveError::Stopped)), "{saved:?}");
        });
        drop(taken);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(folder.names().is_empty());
    }
}

/// Several at the same time each get a name of their own, and nobody gets another's content.
#[test]
fn files_of_the_same_name_do_not_meet() {
    let folder = &Folder::new();
    std::thread::scope(|scope| {
        for writer in 0_u8..6 {
            scope.spawn(move || {
                for round in 0_u8..50 {
                    let mut part = Part::new(&folder.0, "a.b").expect("a name");
                    part.write(&[writer, round]).expect("written");
                    if round % 5 == 0 {
                        // It does not come.
                        continue;
                    }
                    let saved = part.finish(&folder.0, "a.b").expect("saved");
                    assert_eq!(fs::read(saved).expect("there"), [writer, round]);
                }
            });
        }
    });
    let names = folder.names();
    assert_eq!(names.len(), 6 * 40, "{names:?}");
    assert!(names.iter().all(|name| name.ends_with(".b")), "{names:?}");
}

/// Also on a path that is longer than Windows once allowed.
#[test]
fn a_saved_file_is_marked() {
    let stand_in = server(1, |_, _| None);
    let folder = Folder::new();
    for name in ["a.exe".to_owned(), format!("{}.exe", "a".repeat(196))] {
        let saved = save(&stand_in, &folder.0, &file(&name, 1)).expect("saved");
        let there = saved.file_name().and_then(|name| name.to_str());
        assert_eq!(there, Some(&*name));
        #[cfg(windows)]
        {
            let mut stream = saved.into_os_string();
            stream.push(":Zone.Identifier");
            let mark = fs::read_to_string(stream).expect("marked");
            assert!(mark.contains("ZoneId=3"), "{mark}");
        }
    }
}

#[test]
fn names_are_only_names() {
    let long = format!("{}.png", "ş".repeat(200));
    for (name, safe) in [
        ("tatil 日本 🎉.png", "tatil 日本 🎉.png"),
        ("a (1).tar.gz", "a (1).tar.gz"),
        ("../../etc/passwd", "_.._etc_passwd"),
        ("C:\\Windows\\a.dll", "C__Windows_a.dll"),
        ("a:b", "a_b"),
        ("..", "file"),
        (".", "file"),
        ("", "file"),
        (" . ", "file"),
        (".bashrc", "_bashrc"),
        ("a.txt. . ", "a.txt"),
        ("\u{202e}gnp.exe", "gnp.exe"),
        ("a\u{200b}\u{2066}b\n.c", "ab.c"),
        ("CON", "_CON"),
        ("con.txt", "_con.txt"),
        ("con .txt", "_con .txt"),
        ("Com1.tar.gz", "_Com1.tar.gz"),
        ("lpt¹", "_lpt¹"),
        ("com10", "com10"),
        ("comet", "comet"),
        ("nul", "_nul"),
        ("a.LNK", "a.LNK.download"),
        ("a.url", "a.url.download"),
        ("a.library-ms", "a.library-ms.download"),
        (
            "a.{645ff040-5081-101b-9f08-00aa002f954e}",
            "a.{645ff040-5081-101b-9f08-00aa002f954e}.download",
        ),
        ("Desktop.ini", "Desktop.ini.download"),
        ("a.exe", "a.exe"),
    ] {
        assert_eq!(safe_name(name), safe, "{name:?}");
    }
    // What is cut off cannot uncover something.
    let a = "a".repeat(195);
    for (name, safe) in [
        (
            format!("{a}.lnk.{}", "b".repeat(50)),
            format!("{a}.lnk.download"),
        ),
        (
            format!("{a}.url {}", " ".repeat(50) + "b"),
            format!("{a}.url.download"),
        ),
        (
            format!("desktop.ini.{}x", " ".repeat(220)),
            "desktop.ini.download".to_owned(),
        ),
        (format!("CON{}x", " ".repeat(220)), "_CON".to_owned()),
    ] {
        assert_eq!(duydas_core::check_file_name(&name), Ok(()), "{name:?}");
        assert_eq!(safe_name(&name), safe, "{name:?}");
    }
    let short = safe_name(&long);
    assert!(short.len() <= LONGEST_NAME && short.ends_with("ş.png"));
    assert_eq!(numbered("a.b.c", 3), "a.b (3).c");
    assert_eq!(numbered("a", 3), "a (3)");
}

#[test]
fn a_file_is_read_without_saving_it() {
    let content = content(700_000);
    let file = file("a.png", content.len());
    let stand_in = server(content.len(), |_, _| None);
    let session = session(&stand_in);
    let interrupt = Interrupt::new();
    let mut seen = Vec::new();
    let got = read(&session, &interrupt, &file, &mut |there| {
        assert!(content.starts_with(there));
        seen.push(there.len());
        true
    });
    assert!(got.expect("all of it") == content);
    assert_eq!(seen, [PIECE, 2 * PIECE, 700_000]);
    // Whoever has seen enough is not sent the rest.
    let mut times = 0;
    let got = read(&session, &interrupt, &file, &mut |_| {
        times += 1;
        false
    });
    assert!(matches!(got, Err(SaveError::Stopped)), "{got:?}");
    assert_eq!(times, 1);
    // It may be stopped while the last piece comes.
    let got = read(&session, &interrupt, &file, &mut |there| {
        if there.len() == content.len() {
            interrupt.stop();
        }
        true
    });
    assert!(matches!(got, Err(SaveError::Stopped)), "{got:?}");
}

/// Others wait behind it.
#[test]
fn what_is_only_read_is_given_up_earlier() {
    for (breaks, is_read) in [(2, true), (3, false)] {
        let came = AtomicU64::new(0);
        let stand_in = server(10, move |_, _| {
            let is_break = came.fetch_add(1, Ordering::Relaxed) < breaks;
            is_break.then(|| refuse(500, ErrorCode::INTERNAL, None))
        });
        let (session, interrupt) = (session(&stand_in), Interrupt::new());
        let got = read(&session, &interrupt, &file("a", 10), &mut |_| true);
        assert_eq!(got.is_ok(), is_read, "{got:?}");
    }
}
