//! A program that is asked to stop, which is this one, started again.

#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::env;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use duydas_sys::stop;

const CHILD: &str = "DUYDAS_TEST_STOP";

/// Not a harness's test, as that has threads before the program can say anything.
fn main() {
    if let Ok(how) = env::var(CHILD) {
        child(&how);
        return;
    }
    // What `cargo nextest` and an editor ask for.
    if env::args().any(|word| word == "--list") {
        if !env::args().any(|word| word == "--ignored") {
            let _ = writeln!(io::stdout(), "asked_to_stop: test");
        }
        return;
    }
    one_request_is_told();
    a_second_one_ends_it("stay");
    a_second_one_ends_it("hang");
}

fn child(how: &str) {
    let (tell, told) = channel();
    let hangs = how == "hang";
    stop::on_request(move || {
        let _ = tell.send(());
        if hangs {
            thread::sleep(Duration::from_secs(60));
        }
    })
    .expect("a handler");
    assert!(stop::on_request(|| ()).is_err(), "only one");
    say("ready");
    told.recv().expect("a request");
    say("asked");
    if how != "leave" {
        thread::sleep(Duration::from_secs(60));
    }
    say("done");
}

fn say(word: &str) {
    let mut out = io::stdout();
    writeln!(out, "{word}").expect("written");
    out.flush().expect("written");
}

fn start(how: &str) -> (Child, impl FnMut() -> String) {
    let mut command = Command::new(env::current_exe().expect("this program"));
    command.env(CHILD, how).stdout(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = command.spawn().expect("started");
    let mut lines = BufReader::new(child.stdout.take().expect("its output")).lines();
    let next = move || lines.next().and_then(Result::ok).unwrap_or_default();
    (child, next)
}

fn one_request_is_told() {
    let (mut child, mut next) = start("leave");
    assert_eq!(next(), "ready");
    ask(&child);
    assert_eq!(next(), "asked");
    assert_eq!(next(), "done");
    assert!(ended(&mut child).success());
}

fn a_second_one_ends_it(how: &str) {
    let (mut child, mut next) = start(how);
    assert_eq!(next(), "ready");
    ask(&child);
    assert_eq!(next(), "asked");
    ask(&child);
    assert!(!ended(&mut child).success());
    assert_eq!(next(), "");
}

fn ended(child: &mut Child) -> ExitStatus {
    let begun = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("a child") {
            return status;
        }
        if begun.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            panic!("it goes on");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn ask(child: &Child) {
    let id = child.id().to_string();
    let asked = Command::new("kill").args(["-TERM", &id]).status();
    assert!(asked.expect("kill").success());
}

#[cfg(windows)]
fn ask(child: &Child) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    }
    const CTRL_BREAK_EVENT: u32 = 1;
    // SAFETY: it takes two numbers. The child is a group of its own.
    let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) };
    assert_ne!(sent, 0, "{}", io::Error::last_os_error());
}
