//! Starts the app as a user does and waits for its first frame. It opens a window, so it only
//! runs where `DUYDAS_TEST_START` is set, as in CI.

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

#[test]
fn the_app_shows_its_first_frame() {
    if std::env::var_os("DUYDAS_TEST_START").is_none() {
        return;
    }
    let mut app = Running(
        Command::new(env!("CARGO_BIN_EXE_duydas-desktop"))
            .env("DUYDAS_PERF", "1")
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
}
