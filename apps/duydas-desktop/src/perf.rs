//! Markers of the start, which `docs/performance.md` explains. Enabled with `DUYDAS_PERF=1`;
//! otherwise inert.

use std::cell::Cell;
use std::io::{self, Write as _};
use std::time::Instant;

/// Knows when the process started, and what it reported.
#[derive(Debug)]
pub(crate) struct Probe {
    started: Instant,
    is_present: Cell<bool>,
    is_interactive: Cell<bool>,
}

impl Probe {
    pub(crate) fn from_env() -> Option<Self> {
        std::env::var_os("DUYDAS_PERF").map(|_| Self {
            started: Instant::now(),
            is_present: Cell::new(false),
            is_interactive: Cell::new(false),
        })
    }

    /// Reports the first frame on screen, once.
    pub(crate) fn first_present(&self) {
        self.report(&self.is_present, "first_present_ms");
    }

    /// Reports, once, that a channel is on screen with its messages, and the field to write in.
    pub(crate) fn interactive(&self) {
        self.report(&self.is_interactive, "interactive_ms");
    }

    fn report(&self, is_reported: &Cell<bool>, marker: &str) {
        if is_reported.replace(true) {
            return;
        }
        let ms = self.started.elapsed().as_secs_f64() * 1000.0;
        // Whoever measures may have stopped reading. The app goes on then.
        let _ = writeln!(io::stdout(), "duydas-perf {marker}={ms:.1}");
    }
}
