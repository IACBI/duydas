//! Starts the app as a user does and waits for its first frame, then, on Windows and Linux, uses
//! it as a screen reader does. It opens a window, so it only runs where `DUYDAS_TEST_START` is
//! set, as in CI. The app keeps nothing here, and does not see the session of whoever runs this.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[cfg(any(windows, target_os = "linux"))]
mod chat;

const PATIENCE: Duration = Duration::from_secs(60);

/// Ends the app however the test ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The app, started, once it shows its first frame.
fn start() -> Running {
    let mut app = Running(
        Command::new(env!("CARGO_BIN_EXE_duydas-desktop"))
            .env("DUYDAS_PERF", "1")
            .env("DUYDAS_TEMPORARY", "1")
            .stdout(Stdio::piped())
            .spawn()
            .expect("started"),
    );
    let out = app.0.stdout.take().expect("piped");
    let (found, marker) = mpsc::channel();
    // The channel closes without the marker if the app ends without showing it.
    std::thread::spawn(move || {
        let mut lines = BufReader::new(out).lines().map_while(Result::ok);
        if lines.any(|line| line.starts_with("duydas-perf first_present_ms=")) {
            let _ = found.send(());
        }
    });
    let shown = marker.recv_timeout(PATIENCE);
    let ended = app.0.try_wait().expect("the app's status");
    assert_eq!((shown, ended), (Ok(()), None), "shown, and still running");
    app
}

#[cfg(any(windows, target_os = "linux"))]
const ADMINISTRATOR: u64 = 1 << 63;

/// The server that the scripts expect: two channels, the first with 60 messages, and a user who may
/// run it.
#[cfg(any(windows, target_os = "linux"))]
fn server() -> chat::Chat {
    let chat = chat::Chat::new(&[(3, "genel", 60), (9, "oyun", 1)]);
    chat.permit(ADMINISTRATOR);
    chat.role(1, "everyone", 1 << 1, &[1, 2, 4, 5]);
    chat.take_calls_of(2);
    chat.call(9, &["bora", "cem"]);
    chat
}

/// What reached the server is what was written.
#[cfg(any(windows, target_os = "linux"))]
fn check(server: &chat::Chat) {
    assert_eq!(server.contents(3)[60..], ["Merhaba dünya, 日本語"]);
    assert_eq!(server.answers(3), [(63, 60)]);
    // One emoji was taken back, and one stayed. A reaction has a number too, as a message does.
    assert_eq!(server.reactions(3, 60), []);
    assert_eq!(server.reactions(3, 63), [("👍".to_owned(), 1, true)]);
    // The only message there was deleted.
    assert_eq!(server.contents(9), [""; 0]);
    // The channel that was made, with the one who was added to it, and the invite into two.
    assert_eq!(server.members(10), [4]);
    let into = |invite: &duydas_proto::requests::Invite| {
        let channels = invite.channels.iter().map(|channel| channel.id);
        channels.collect::<Vec<_>>()
    };
    let invites: Vec<_> = server.invites().iter().map(into).collect();
    assert_eq!(invites, [[10, 3]]);
    // The call that is full.
    assert_eq!(server.joins(), [9]);
    // The role that was made, to invite, with the one who got it.
    assert_eq!(server.roles()[1..], [("kapı".to_owned(), 1 << 9, vec![4])]);
}

#[test]
fn the_app_shows_its_first_frame() {
    if std::env::var_os("DUYDAS_TEST_START").is_some() {
        start();
    }
}

/// Signs in, reads, writes, sends, changes the language and signs out as a screen reader does
/// (ADR 0042).
#[cfg(windows)]
#[test]
fn a_screen_reader_reads_writes_and_sends() {
    if std::env::var_os("DUYDAS_TEST_START").is_none() {
        return;
    }
    let app = start();
    let server = server();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/screen_reader.ps1");
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script)
        .arg("-ProcessId")
        .arg(app.0.id().to_string())
        .arg("-Server")
        .arg(&server.address)
        .output()
        .expect("PowerShell runs");
    let said = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {said}", output.status);
    check(&server);
}

/// Signs in, reads, writes, sends, changes the language and signs out as Orca does, through
/// libatspi (ADR 0042). It needs a session bus with at-spi2-core, and Python's bindings of libatspi: it runs where
/// `DUYDAS_TEST_ATSPI` is set too, as in CI.
#[cfg(target_os = "linux")]
#[test]
fn a_screen_reader_reads_writes_and_sends() {
    if std::env::var_os("DUYDAS_TEST_START").is_none()
        || std::env::var_os("DUYDAS_TEST_ATSPI").is_none()
    {
        return;
    }
    let app = start();
    let server = server();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/screen_reader.py");
    // If Python crashes in libatspi, this says where.
    let output = Command::new("python3")
        .args(["-X", "faulthandler"])
        .arg(script)
        .arg(app.0.id().to_string())
        .arg(&server.address)
        .output()
        .expect("Python runs");
    let said = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {said}", output.status);
    check(&server);
}
