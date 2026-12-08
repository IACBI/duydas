//! Duydaş desktop client.
//!
//! Phase 0 shell: live language switching, locale-aware formatting preview and an IME-aware
//! composer with local echo. Networking arrives with `duydas-client` in Phase 1.

// No console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod perf;

use std::process::ExitCode;

fn main() -> ExitCode {
    let probe = perf::Probe::from_env();
    let app = app::App::new(duydas_i18n::Localizer::system(), probe);
    match duydas_toolkit::run(app.settings(), app) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("duydas: {error}");
            ExitCode::FAILURE
        }
    }
}
