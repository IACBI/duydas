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
mod settings;

use std::process::ExitCode;

use duydas_client::calls::held;

/// So much news waits for the window at most. The thread that tells it waits then, and so does the
/// server (ADR 0130).
const MOST_NEWS: usize = 128;

fn main() -> ExitCode {
    let probe = perf::Probe::from_env();
    let keeping = match backend::Keeping::from_env() {
        Ok(keeping) => keeping,
        Err(error) => {
            eprintln!("duydas: {error}");
            return ExitCode::FAILURE;
        }
    };
    let settings = settings::Settings::read(keeping.folder().as_deref());
    let connect = |sender: duydas_toolkit::Sender<app::Message>| {
        let tell = move |event| {
            sender.send_with_room(app::Message::Backend(event), MOST_NEWS);
        };
        let commands = backend::start(keeping, tell).ok()?;
        Some(Box::new(move |command| commands.send(command)) as app::Commands)
    };
    let l10n = settings
        .language
        .map_or_else(duydas_i18n::Localizer::system, duydas_i18n::Localizer::new);
    let app = app::App::new(l10n, settings, held::choice(), Box::new(connect), probe);
    match duydas_toolkit::run(app.settings(), app) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("duydas: {error}");
            ExitCode::FAILURE
        }
    }
}
