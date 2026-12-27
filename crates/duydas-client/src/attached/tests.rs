use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, MutexGuard};
use std::thread::{self, JoinHandle};

use duydas_proto::Message as _;
use duydas_proto::requests::{NewFile, Tokens, Upload};
use duydas_proto::v1::SendMessage;

use super::*;
use crate::outbox::{New, Next, NextUpload};
use crate::secret::Secret;
use crate::session::Memory;
use crate::stand_in::{Asked, Reply, StandIn, answer, refuse, written};

const PIECE: usize = PIECE_BYTES as usize;
const PATIENCE: Duration = Duration::from_secs(20);
const QUARTER: u32 = 15 * 60 * 1000;

/// A folder of the test's own.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("duydas-attached-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).expect("a folder");
        Self(path)
    }

    /// A file of so many bytes, which are not the same in any two pieces.
    fn file(&self, name: &str, bytes: usize) -> Attached {
        let path = self.0.join(name);
        fs::write(&path, content(bytes)).expect("written");
        Attached::new(&path).expect("a file")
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

/// A file on the server.
#[derive(Clone, Default)]
struct There {
    id: u64,
    upload_id: Vec<u8>,
    name: String,
    bytes: u64,
    pieces: Vec<Vec<u8>>,
    is_given_up: bool,
}

#[derive(Default)]
struct Disk(Mutex<Vec<There>>);

impl Disk {
    fn files(&self) -> MutexGuard<'_, Vec<There>> {
        self.0.lock().expect("no panic")
    }

    /// Does what the server does.
    fn answer(&self, before: usize, asked: &Asked) -> Reply {
        let nothing = || Reply::Say(b"HTTP/1.1 204 x\r\n\r\n".to_vec());
        let mut files = self.files();
        if asked.line == "POST /v1/files" {
            let new = NewFile::decode(&asked.body).expect("a file");
            let is_it = |file: &&There| file.upload_id == new.upload_id && !file.is_given_up;
            if let Some(file) = files.iter().find(is_it) {
                assert_eq!((&file.name, file.bytes), (&new.name, new.bytes));
                let pieces = file.pieces.len() as u64;
                let file_id = file.id;
                return answer(200, &Upload { file_id, pieces });
            }
            let file_id = 100 + files.len() as u64;
            files.push(There {
                id: file_id,
                upload_id: new.upload_id,
                name: new.name,
                bytes: new.bytes,
                ..There::default()
            });
            return answer(200, &Upload { file_id, pieces: 0 });
        }
        if let Some(target) = asked.line.strip_prefix("PUT /v1/files/") {
            let (file_id, number) = target.split_once("/pieces/").expect("a piece");
            let is_it = |file: &&mut There| file.id.to_string() == file_id && !file.is_given_up;
            let Some(file) = files.iter_mut().find(is_it) else {
                return refuse(404, ErrorCode::NOT_ALLOWED, None);
            };
            // The one before comes again if its answer did not arrive.
            let number: usize = number.parse().expect("a number");
            if number + 1 != file.pieces.len() {
                assert_eq!(number, file.pieces.len());
                file.pieces.push(asked.body.clone());
            }
            return nothing();
        }
        if let Some(file_id) = asked.line.strip_prefix("DELETE /v1/files/") {
            let is_it = |file: &&mut There| file.id.to_string() == file_id;
            files.iter_mut().find(is_it).expect("there").is_given_up = true;
            return nothing();
        }
        let tokens = Tokens {
            access_token: format!("duydas_a_{before}"),
            refresh_token: format!("duydas_r_{before}"),
            access_for_ms: QUARTER,
        };
        answer(200, &tokens)
    }
}

/// Someone who uploads.
struct Uploads {
    session: Arc<Mutex<Session>>,
    outbox: Outbox,
    interrupt: Interrupt,
    changes: Receiver<()>,
    thread: JoinHandle<bool>,
}

impl Uploads {
    fn start(stand_in: &StandIn, outbox: &Outbox) -> Self {
        let (password, vault) = (Secret::new("x".to_owned()), Box::new(Memory::default()));
        let session = Session::sign_in(stand_in.server(), vault, "ada", &password, None, "laptop");
        let session = Arc::new(Mutex::new(session.expect("a session")));
        let (interrupt, (tell, changes)) = (Interrupt::new(), mpsc::channel());
        let its = (Arc::clone(&session), outbox.clone(), interrupt.clone());
        let thread = thread::spawn(move || {
            let mut changed = || {
                let _ = tell.send(());
            };
            upload(&its.0, &its.1, &its.2, &mut changed)
        });
        Self {
            session,
            outbox: outbox.clone(),
            interrupt,
            changes,
            thread,
        }
    }

    /// Waits until the outbox is so.
    fn until(&self, is_so: impl Fn(&Outbox) -> bool) {
        let start = Instant::now();
        while !is_so(&self.outbox) {
            assert!(start.elapsed() < PATIENCE, "{:?}", self.outbox.messages());
            let _ = self.changes.recv_timeout(Duration::from_millis(10));
        }
    }

    /// Whether the session is over.
    fn stop(self) -> bool {
        self.interrupt.stop();
        self.thread.join().expect("no panic")
    }
}

fn write(outbox: &Outbox, content: &str, files: Vec<Attached>) -> SendId {
    let new = New {
        channel_id: 3,
        content: content.to_owned(),
        files,
        ..New::default()
    };
    outbox.send(new).expect("random")
}

/// The next message that goes, with how many files.
fn next(outbox: &Outbox) -> Option<SendMessage> {
    match outbox.next(4000, Instant::now()) {
        Next::Send(message) => Some(message),
        _ => None,
    }
}

fn refused(outbox: &Outbox) -> Option<ErrorCode> {
    outbox.messages().first().expect("a message").refused
}

fn is_uploaded(outbox: &Outbox) -> bool {
    let messages = outbox.messages();
    messages
        .iter()
        .all(|m| m.files.iter().all(|f| f.file_id != 0))
}

#[test]
fn a_message_goes_once_its_files_are_there() {
    let disk = Arc::new(Disk::default());
    let its = Arc::clone(&disk);
    let stand_in = StandIn::new(move |before, asked| its.answer(before, asked));
    let (folder, outbox) = (Folder::new(), Outbox::default());
    let files = vec![
        folder.file("tatil 日本.png", 2 * PIECE + 5),
        folder.file("boş", 0),
        folder.file("a.txt", PIECE),
    ];
    let send_id = write(&outbox, "", files);
    write(&outbox, "after", Vec::new());
    // What has no files does not wait for it.
    assert_eq!(next(&outbox).expect("the second").content, "after");
    assert!(next(&outbox).is_none());

    let uploads = Uploads::start(&stand_in, &outbox);
    uploads.until(is_uploaded);
    assert_eq!(outbox.uploaded_bytes(&send_id), 3 * PIECE as u64 + 5);
    uploads.outbox.written(&outbox.messages()[1].send_id, 3);
    let message = next(&outbox).expect("the first");
    let ids: Vec<_> = message.files.iter().map(|file| file.id).collect();
    assert_eq!((&*message.content, &*ids), ("", &[100, 101, 102][..]));
    assert!(!uploads.stop());

    let there = disk.files();
    let names: Vec<_> = there.iter().map(|file| &*file.name).collect();
    assert_eq!(names, ["tatil 日本.png", "boş", "a.txt"]);
    for (file, bytes) in there.iter().zip([2 * PIECE + 5, 0, PIECE]) {
        assert_eq!(file.bytes, bytes as u64);
        assert!(file.pieces.concat() == content(bytes), "{}", file.name);
        assert!(file.pieces.iter().all(|piece| piece.len() <= PIECE));
    }
    // One connection for all of it, beside the session's.
    let asked = stand_in.asked.lock().expect("no panic");
    assert!(asked.iter().skip(1).all(|asked| asked.connection == 1));
    assert_eq!(asked[1].token(), Some("duydas_a_0"));
}

/// The connection breaks while a piece is on its way, and the app ends and starts again.
#[test]
fn an_upload_goes_on_where_it_was() {
    let disk = Arc::new(Disk::default());
    let (its, cuts) = (Arc::clone(&disk), AtomicU64::new(0));
    let stand_in = StandIn::new(move |before, asked| {
        let reply = its.answer(before, asked);
        // The second piece arrives, its answer does not, and neither do the next ones.
        if asked.line.ends_with("/pieces/1") && cuts.fetch_add(1, Ordering::Relaxed) < 2 {
            return Reply::Cut(Vec::new());
        }
        reply
    });
    let (folder, outbox) = (Folder::new(), Outbox::default());
    let send_id = write(&outbox, "x", vec![folder.file("a", 4 * PIECE)]);
    let uploads = Uploads::start(&stand_in, &outbox);
    uploads.until(|outbox| outbox.uploaded_bytes(&send_id) >= PIECE as u64);
    uploads.stop();

    let outbox = Outbox::new(outbox.messages());
    let uploads = Uploads::start(&stand_in, &outbox);
    uploads.until(is_uploaded);
    uploads.stop();
    let there = disk.files();
    assert_eq!(there.len(), 1);
    assert!(there[0].pieces.concat() == content(4 * PIECE));
    let first = |(_, line): &(usize, String)| line.ends_with("/pieces/0");
    assert_eq!(
        stand_in.lines().iter().filter(|line| first(line)).count(),
        1
    );
}

#[test]
fn a_file_that_was_changed_is_not_sent() {
    let disk = Arc::new(Disk::default());
    let its = Arc::clone(&disk);
    let stand_in = StandIn::new(move |before, asked| its.answer(before, asked));
    let (folder, outbox) = (Folder::new(), Outbox::default());
    let file = folder.file("a", 10);
    let path = file.path.clone();
    let send_id = write(&outbox, "", vec![file]);
    fs::write(&path, content(11)).expect("written");
    let uploads = Uploads::start(&stand_in, &outbox);
    uploads.until(|outbox| refused(outbox).is_some());
    assert_eq!(refused(&outbox), Some(ErrorCode::FILE_GONE));
    assert!(disk.files().is_empty());

    // The user wants to send it as it is now.
    assert!(outbox.retry(&send_id));
    uploads.until(is_uploaded);
    assert!(disk.files()[0].pieces.concat() == content(11));

    // One that is away cannot be sent, however often one tries.
    let gone = folder.file("b", 10);
    fs::remove_file(&gone.path).expect("gone");
    outbox.remove(&send_id).expect("there");
    let send_id = write(&outbox, "", vec![gone]);
    for _ in 0..2 {
        uploads.until(|outbox| refused(outbox).is_some());
        assert_eq!(refused(&outbox), Some(ErrorCode::FILE_GONE));
        assert!(outbox.retry(&send_id));
    }
    uploads.stop();
}

/// The one that the server has, and what it has of the other.
#[test]
fn what_it_was_before_is_given_up() {
    let (folder, outbox) = (Folder::new(), Outbox::default());
    let files = ["a", "b"].map(|name| folder.file(name, 10));
    let send_id = write(&outbox, "", files.to_vec());
    let now = Instant::now();
    for (file, number, there) in [(&files[0], 7, 10), (&files[1], 8, 6)] {
        assert_eq!(
            outbox.next_upload(now),
            NextUpload::Upload(send_id, file.clone())
        );
        assert!(outbox.uploading(&send_id, file, number, there));
        if number == 7 {
            outbox.uploaded(&send_id, file, number);
        }
    }
    assert_eq!(outbox.uploaded_bytes(&send_id), 16);
    outbox.upload_failed(&send_id, &files[1], Some(ErrorCode::FILE_GONE), None, now);
    for file in &files {
        fs::write(&file.path, content(11)).expect("written");
    }
    assert!(outbox.retry(&send_id));
    assert_eq!(outbox.uploaded_bytes(&send_id), 0);
    let mut given_up = [0; 2].map(|_| match outbox.next_upload(now) {
        NextUpload::GiveUp(file_id) => file_id,
        other => panic!("{other:?}"),
    });
    given_up.sort_unstable();
    assert_eq!(given_up, [7, 8]);
    let NextUpload::Upload(_, first) = outbox.next_upload(now) else {
        panic!("nothing to upload");
    };
    assert_eq!((first.name, first.bytes), ("a".to_owned(), 11));
}

/// Nothing of the old one stays on the server, and nobody sees how far that was.
#[test]
fn a_file_that_changes_on_its_way_begins_anew() {
    let disk = Arc::new(Disk::default());
    let its = Arc::clone(&disk);
    let (folder, outbox) = (Folder::new(), Outbox::default());
    let (small, large) = (folder.file("a", 1), folder.file("b", 3 * PIECE));
    let path = large.path.clone();
    let changes = Mutex::new(Some(path.clone()));
    let stand_in = StandIn::new(move |before, asked| {
        if asked.line.ends_with("/101/pieces/1")
            && let Some(path) = changes.lock().expect("no panic").take()
        {
            fs::write(path, content(3)).expect("written");
        }
        its.answer(before, asked)
    });
    let send_id = write(&outbox, "", vec![small, large]);
    let uploads = Uploads::start(&stand_in, &outbox);
    uploads.until(|outbox| refused(outbox).is_some());
    assert_eq!(refused(&outbox), Some(ErrorCode::FILE_GONE));
    assert_eq!(outbox.uploaded_bytes(&send_id), 2 * PIECE as u64 + 1);

    assert!(outbox.retry(&send_id));
    uploads.until(|_| disk.files().len() == 3 && disk.files()[1].is_given_up);
    uploads.until(is_uploaded);
    assert_eq!(outbox.uploaded_bytes(&send_id), 4);
    uploads.stop();
    let there = disk.files();
    // The one that is as it was goes on.
    let given_up: Vec<_> = there.iter().map(|file| file.is_given_up).collect();
    assert_eq!(given_up, [false, true, false]);
    assert!(there[2].pieces.concat() == content(3));
}

/// The same file with the same content, but written anew, is another one: nobody looks into it.
#[test]
fn a_file_is_known_by_its_time() {
    let folder = Folder::new();
    let mut file = folder.file("a", 10);
    assert!(file.open().is_some());
    let before = file.clone();
    file.look_again();
    assert_eq!(file, before);
    let later = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let there = File::options().write(true).open(&file.path).expect("open");
    there.set_modified(later).expect("set");
    drop(there);
    assert!(file.open().is_none());
    file.look_again();
    assert_ne!(file.upload_id, before.upload_id);
    assert_eq!(file.changed_ns, 1_000_000_000_000_000_000);
    assert!(file.open().is_some());
}

#[test]
fn what_nobody_wants_any_more_is_given_up() {
    let disk = Arc::new(Disk::default());
    let its = Arc::clone(&disk);
    let (wait, go) = mpsc::channel::<()>();
    let go = Mutex::new(go);
    let stand_in = StandIn::new(move |before, asked| {
        if asked.line.ends_with("/100/pieces/1") {
            let _ = go.lock().expect("no panic").recv_timeout(PATIENCE);
        }
        its.answer(before, asked)
    });
    let (folder, outbox) = (Folder::new(), Outbox::default());
    let first = write(&outbox, "", vec![folder.file("a", 9 * PIECE)]);
    let uploads = Uploads::start(&stand_in, &outbox);
    uploads.until(|outbox| outbox.uploaded_bytes(&first) == PIECE as u64);
    outbox.remove(&first).expect("there");
    // The answer comes, and the rest does not go.
    wait.send(()).expect("it waits");
    let second = write(&outbox, "", vec![folder.file("b", 1), folder.file("c", 1)]);
    uploads.until(|_| disk.files().len() == 3 && disk.files()[0].is_given_up);
    assert_eq!(disk.files()[0].pieces.len(), 2);
    uploads.until(is_uploaded);
    outbox.remove(&second).expect("there");
    uploads.until(|_| disk.files().iter().all(|file| file.is_given_up));
    uploads.stop();
}

/// The server ended the upload, such as after it was restored from a backup.
#[test]
fn what_the_server_has_lost_is_uploaded_anew_once() {
    for loses in [1, 2] {
        let disk = Arc::new(Disk::default());
        let (its, lost) = (Arc::clone(&disk), AtomicU64::new(0));
        let stand_in = StandIn::new(move |before, asked| {
            if asked.line.ends_with("/pieces/1") && lost.fetch_add(1, Ordering::Relaxed) < loses {
                its.files().last_mut().expect("a file").is_given_up = true;
            }
            its.answer(before, asked)
        });
        let (folder, outbox) = (Folder::new(), Outbox::default());
        write(&outbox, "", vec![folder.file("a", 3 * PIECE)]);
        let uploads = Uploads::start(&stand_in, &outbox);
        uploads.until(|outbox| is_uploaded(outbox) || refused(outbox).is_some());
        uploads.stop();
        let gone = (loses == 2).then_some(ErrorCode::FILE_GONE);
        assert_eq!((refused(&outbox), disk.files().len()), (gone, 2));
    }
}

#[test]
fn a_refusal_is_told_and_a_failure_is_tried_again() {
    for (status, code, is_told) in [
        (413, ErrorCode::TOO_LONG, true),
        (403, ErrorCode::NOT_ALLOWED, true),
        (507, ErrorCode::NO_ROOM, true),
        (500, ErrorCode::INTERNAL, false),
        (429, ErrorCode::RATE_LIMITED, false),
    ] {
        let disk = Disk::default();
        let failed = AtomicU64::new(0);
        let stand_in = StandIn::new(move |before, asked| {
            if asked.line == "POST /v1/files" && failed.fetch_add(1, Ordering::Relaxed) == 0 {
                return refuse(status, code, Some(1));
            }
            disk.answer(before, asked)
        });
        let (folder, outbox) = (Folder::new(), Outbox::default());
        write(&outbox, "", vec![folder.file("a", 1)]);
        let uploads = Uploads::start(&stand_in, &outbox);
        uploads.until(|outbox| is_uploaded(outbox) || refused(outbox).is_some());
        assert_eq!(refused(&outbox), is_told.then_some(code));
        uploads.stop();
    }
}

/// A token that does not hold is replaced once, by the session, which goes on with the new one.
#[test]
fn an_upload_renews_the_session() {
    let disk = Arc::new(Disk::default());
    let its = Arc::clone(&disk);
    let stand_in = StandIn::new(move |before, asked| {
        if asked.line.contains("/v1/files") && asked.token() == Some("duydas_a_0") {
            return refuse(401, ErrorCode::UNAUTHORIZED, None);
        }
        its.answer(before, asked)
    });
    let (folder, outbox) = (Folder::new(), Outbox::default());
    write(&outbox, "", vec![folder.file("a", 2 * PIECE)]);
    let uploads = Uploads::start(&stand_in, &outbox);
    uploads.until(is_uploaded);
    let renewed = |line: &(usize, String)| line.1.contains("refresh");
    assert_eq!(stand_in.lines().iter().filter(|l| renewed(l)).count(), 1);
    let token = lock_token(&uploads.session);
    assert_eq!(token, "duydas_a_2");
    uploads.stop();
}

fn lock_token(session: &Mutex<Session>) -> String {
    let access = session.lock().expect("no panic").access();
    access.expect("a token").0.text().to_owned()
}

#[test]
fn a_session_that_is_over_ends_it() {
    let disk = Disk::default();
    let stand_in = StandIn::new(move |before, asked| {
        if before > 0 {
            return refuse(401, ErrorCode::UNAUTHORIZED, None);
        }
        disk.answer(before, asked)
    });
    let (folder, outbox) = (Folder::new(), Outbox::default());
    write(&outbox, "", vec![folder.file("a", 1)]);
    let uploads = Uploads::start(&stand_in, &outbox);
    assert!(uploads.thread.join().expect("no panic"));
    // It stays, for whoever signs in again.
    assert_eq!((refused(&outbox), outbox.messages().len()), (None, 1));
}

/// Also while it waits for something to do, or for an answer.
#[test]
fn a_stop_ends_it_at_once() {
    let disk = Disk::default();
    let stand_in = StandIn::new(move |before, asked| {
        if asked.line.starts_with("PUT") {
            return Reply::Nothing;
        }
        disk.answer(before, asked)
    });
    for is_busy in [false, true] {
        let (folder, outbox) = (Folder::new(), Outbox::default());
        let asked = stand_in.lines().len();
        if is_busy {
            write(&outbox, "", vec![folder.file("a", 1)]);
        }
        let uploads = Uploads::start(&stand_in, &outbox);
        uploads.until(|_| !is_busy || stand_in.lines().len() == asked + 3);
        let start = Instant::now();
        assert!(!uploads.stop());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}

/// A server that is none answers with something that would seem to be a file.
#[test]
fn nothing_goes_with_a_file_that_is_none() {
    let stand_in = StandIn::new(move |before, asked| match before {
        0 => Disk::default().answer(before, asked),
        1 => Reply::Say(written(200, "application/x-protobuf", "", &[])),
        // More pieces than it has.
        _ => {
            let (file_id, pieces) = (1, 2);
            answer(200, &Upload { file_id, pieces })
        }
    });
    let (folder, outbox) = (Folder::new(), Outbox::default());
    write(&outbox, "", vec![folder.file("a", 0)]);
    let uploads = Uploads::start(&stand_in, &outbox);
    uploads.until(|_| stand_in.lines().len() >= 3);
    uploads.stop();
    assert!(!is_uploaded(&outbox));
}

#[test]
fn only_files_can_go_with_a_message() {
    let folder = Folder::new();
    let told = |path: &Path| Attached::new(path).expect_err("no file").to_string();
    assert_eq!(told(&folder.0), "this is no file");
    let nothing = Attached::new(&folder.0.join("nothing"));
    assert!(matches!(nothing, Err(AttachError::Unreadable(_))));
    let file = folder.file("a b.txt", 7);
    assert_eq!((&*file.name, file.bytes, file.file_id), ("a b.txt", 7, 0));
    assert!(file.path.is_absolute());
    let shown = format!("{file:?}");
    assert!(!shown.contains("a b.txt"), "{shown}");
}

#[test]
fn a_file_is_known_by_its_length_and_its_time() {
    let folder = Folder::new();
    let file = folder.file("a", 10);
    let time = fs::metadata(&file.path).and_then(|there| there.modified());
    let time = time.expect("a time");
    let write = |bytes, time| {
        fs::write(&file.path, content(bytes)).expect("written");
        let there = File::options().write(true).open(&file.path);
        there
            .and_then(|there| there.set_modified(time))
            .expect("set");
        file.open().is_some()
    };
    assert!(write(10, time));
    assert!(!write(11, time));
    assert!(!write(10, time + Duration::from_secs(1)));
}

#[test]
fn a_long_name_is_cut_between_its_characters() {
    // The cut is within one of them for one of the two.
    for start in ["", "a"] {
        let name = format!("{start}{}.pdf", "ğ".repeat(300));
        let short = shorten(&name, 255);
        assert!((253..=255).contains(&short.len()), "{}", short.len());
        assert!(short.starts_with(start) && short.ends_with("ğ.pdf"));
    }
}

#[test]
fn names_are_ones_that_the_server_takes() {
    let long = format!("{}.tar.gz", "ş".repeat(200));
    let longest = format!("{}.gz", "ş".repeat(124));
    let tail = format!("a.{}", "b".repeat(300));
    for (name, sent) in [
        ("tatil 日本 🎉.png", "tatil 日本 🎉.png"),
        ("a\nb\u{202e}c.txt", "abc.txt"),
        ("  a.txt ", "a.txt"),
        ("a\\b/c", "abc"),
        ("\u{7}", "file"),
        ("", "file"),
        ("..", "file"),
    ] {
        assert_eq!(sent_name(name), sent, "{name:?}");
    }
    let short = sent_name(&long);
    assert!(short.len() <= 255 && short.ends_with("ş.gz"), "{short}");
    assert!(short.len() >= longest.len() - 6, "{}", short.len());
    // An ending of that length is none.
    assert_eq!(sent_name(&tail), tail[..255]);
}
