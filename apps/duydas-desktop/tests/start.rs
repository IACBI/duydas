//! Starts the app as a user does and waits for its first frame, then, on Windows and Linux, uses
//! it as a screen reader does. It opens a window, so it only runs where `DUYDAS_TEST_START` is
//! set, as in CI. The app keeps nothing here, and does not see the session of whoever runs this.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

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

/// A server that lets everyone sign in and out. Gives its address.
#[cfg(any(windows, target_os = "linux"))]
fn server() -> String {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    use duydas_proto::Message;
    use duydas_proto::requests::Tokens;

    fn serve(stream: &TcpStream) -> std::io::Result<()> {
        let mut input = BufReader::new(stream);
        loop {
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                if input.read_line(&mut line)? == 0 {
                    return Ok(());
                }
                if line.trim().is_empty() {
                    break;
                }
                head.push(line.trim().to_ascii_lowercase());
            }
            let length = head.iter().find_map(|l| l.strip_prefix("content-length:"));
            let length: u64 = length.map_or(0, |l| l.trim().parse().expect("a length"));
            std::io::copy(&mut (&mut input).take(length), &mut std::io::sink())?;
            let mut output = stream;
            if head[0].starts_with("post /v1/sessions ") {
                let tokens = Tokens {
                    access_token: "duydas_a_1".to_owned(),
                    refresh_token: "duydas_r_1".to_owned(),
                    access_for_ms: 900_000,
                };
                let body = tokens.encode();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-protobuf\r\n\
                     Content-Length: {}\r\n\r\n",
                    body.len()
                );
                output.write_all(&[head.as_bytes(), &body].concat())?;
            } else {
                output.write_all(b"HTTP/1.1 204 No Content\r\n\r\n")?;
            }
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = format!("http://{}", listener.local_addr().expect("its address"));
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            std::thread::spawn(move || serve(&stream));
        }
    });
    address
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
        .arg(server())
        .output()
        .expect("PowerShell runs");
    let said = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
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
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/screen_reader.py");
    let output = Command::new("python3")
        .arg(script)
        .arg(app.0.id().to_string())
        .arg(server())
        .output()
        .expect("Python runs");
    let said = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
}
