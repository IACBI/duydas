//! How long it takes from starting the app until its user can read and write, with a session and a
//! channel from the last time: `interactive` in `docs/performance.md`.
//!
//! ```text
//! DUYDAS_MEASURE=11 cargo test --release -p duydas-desktop --test interactive -- --nocapture
//! ```
//!
//! It opens windows and uses the system's store for secrets, so it only runs where that or
//! `DUYDAS_TEST_START` is set, and on Linux also `DUYDAS_TEST_KEYCHAIN`. The app has a profile of
//! its own here, so it does not see the session of whoever runs this. Not on macOS, whose store
//! asks the user before an app gets what another program put there.
#![cfg(any(windows, target_os = "linux"))]
#![allow(clippy::print_stdout, reason = "it reports what it measured")]

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use duydas_client::Interrupt;
use duydas_client::keychain::Keychain;
use duydas_client::secret::Secret;
use duydas_client::server::Server;
use duydas_client::session::{Session, Vault};
use duydas_net::tls::ClientConfig;

mod chat;

/// It waits for three markers, and has to be over before nextest ends it after two minutes. Then
/// nothing would clean up.
const PATIENCE: Duration = Duration::from_secs(30);
const MESSAGES: u64 = 200;

/// The profile's name. What it kept goes with it.
struct Profile {
    name: String,
    data: PathBuf,
}

impl Profile {
    fn new() -> Self {
        let name = format!("test-{}", std::process::id());
        let data = std::env::temp_dir().join(format!("duydas-{name}"));
        std::fs::create_dir_all(&data).expect("a folder");
        Self { name, data }
    }

    fn keychain(&self) -> Keychain {
        Keychain::of_profile(&self.name)
    }

    fn start(&self) -> App {
        let begin = Instant::now();
        let mut child = Command::new(env!("CARGO_BIN_EXE_duydas-desktop"))
            .env("DUYDAS_PERF", "1")
            .env("DUYDAS_PROFILE", &self.name)
            .env_remove("DUYDAS_TEMPORARY")
            .env("LOCALAPPDATA", &self.data)
            .env("XDG_DATA_HOME", &self.data)
            .stdout(Stdio::piped())
            .spawn()
            .expect("started");
        let out = child.stdout.take().expect("piped");
        let (tell, markers) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tell.send((line, begin.elapsed()));
            }
        });
        App { child, markers }
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = self.keychain().clear();
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

struct App {
    child: Child,
    markers: mpsc::Receiver<(String, Duration)>,
}

impl App {
    /// How long after the start it reported this.
    fn reports(&self, marker: &str) -> Duration {
        let begin = Instant::now();
        while let Ok((line, at)) = self
            .markers
            .recv_timeout(PATIENCE.saturating_sub(begin.elapsed()))
        {
            if line.starts_with(&format!("duydas-perf {marker}=")) {
                return at;
            }
        }
        panic!("no {marker}");
    }

    #[cfg(windows)]
    fn memory(&self) -> String {
        let script = format!(
            "$p = Get-Process -Id {}; '{{0:N1}} MB private, {{1:N1}} MB working set' -f \
             ($p.PrivateMemorySize64/1MB), ($p.WorkingSet64/1MB)",
            self.child.id()
        );
        let output = Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output();
        String::from_utf8_lossy(&output.expect("it runs").stdout)
            .trim()
            .to_owned()
    }

    #[cfg(target_os = "linux")]
    fn memory(&self) -> String {
        let path = format!("/proc/{}/smaps_rollup", self.child.id());
        let all = std::fs::read_to_string(path).expect("its memory");
        let line = all.lines().find(|line| line.starts_with("Pss:"));
        line.expect("there is one").to_owned()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tell(what: &str, mut times: Vec<Duration>) {
    times.sort();
    let ms = |at: usize| times[at].as_secs_f64() * 1000.0;
    let last = times.len() - 1;
    println!(
        "{what}: p50 {:.0} ms ({:.0}-{:.0}) in {} starts",
        ms(times.len() / 2),
        ms(0),
        ms(last),
        times.len()
    );
}

#[test]
fn a_channel_from_the_last_time_is_there_at_the_start() {
    let runs = std::env::var("DUYDAS_MEASURE").ok();
    let runs: Option<usize> = runs.map(|runs| runs.parse().expect("a number of starts"));
    let may_start = runs.is_some() || std::env::var_os("DUYDAS_TEST_START").is_some();
    let has_store = cfg!(windows) || std::env::var_os("DUYDAS_TEST_KEYCHAIN").is_some();
    if !may_start || !has_store {
        return;
    }
    let server = chat::Chat::new(&[(3, "genel", MESSAGES), (9, "oyun", 1)]);
    let profile = Profile::new();
    let trust = ClientConfig::system().expect("the system's authorities");
    let address = server.address.parse().expect("an address");
    let to_server = Server::new(address, Arc::new(trust), Interrupt::new());
    let password = Secret::new("correct horse battery".to_owned());
    let vault = Box::new(profile.keychain());
    let session =
        Session::sign_in(to_server, vault, "ada", &password, None, "test").expect("signed in");
    assert!(session.is_kept(), "the system has a store");
    drop(session);

    // This one gets the messages from the server.
    profile.start().reports("interactive_ms");
    // And these have only what is on the device.
    server.shut(true);
    let (mut first, mut interactive, mut memory) = (Vec::new(), Vec::new(), String::new());
    for _ in 0..runs.unwrap_or(1) {
        let app = profile.start();
        first.push(app.reports("first_present_ms"));
        interactive.push(app.reports("interactive_ms"));
        std::thread::sleep(Duration::from_millis(1000));
        memory = app.memory();
    }
    tell("spawn -> first_present", first);
    tell("spawn -> interactive", interactive);
    println!("then {memory}");
}
