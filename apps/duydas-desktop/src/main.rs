//! Duydaş desktop client.
//!
//! People sign in to a server that they or someone they know hosts, and read and write in the
//! channels they are in.

// No console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod backend;
#[cfg(test)]
#[path = "../tests/chat/mod.rs"]
mod chat;
mod perf;

use std::process::ExitCode;

fn main() -> ExitCode {
    let probe = perf::Probe::from_env();
    let keeping = match backend::Keeping::from_env() {
        Ok(keeping) => keeping,
        Err(error) => {
            eprintln!("duydas: {error}");
            return ExitCode::FAILURE;
        }
    };
    let connect = |sender: duydas_toolkit::Sender<app::Message>| {
        let tell = move |event| {
            sender.send(app::Message::Backend(event));
        };
        let commands = backend::start(keeping, tell).ok()?;
        Some(Box::new(move |command| commands.send(command)) as app::Commands)
    };
    let l10n = duydas_i18n::Localizer::system();
    let app = app::App::new(l10n, Box::new(connect), probe);
    match duydas_toolkit::run(app.settings(), app) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("duydas: {error}");
            ExitCode::FAILURE
        }
    }
}
