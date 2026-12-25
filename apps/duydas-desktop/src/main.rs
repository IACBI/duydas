//! Duydaş desktop client.
//!
//! People sign in to a server that they or someone they know hosts. The conversation only shows
//! what is typed so far: channels and their messages come next in Phase 1.

// No console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod backend;
mod perf;

use std::process::ExitCode;

fn main() -> ExitCode {
    let probe = perf::Probe::from_env();
    let connect = |sender: duydas_toolkit::Sender<app::Message>| {
        let tell = move |event| {
            sender.send(app::Message::Backend(event));
        };
        backend::start(backend::Keeping::from_env(), tell).ok()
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
