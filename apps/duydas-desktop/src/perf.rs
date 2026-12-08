//! Startup marker for `cargo xtask perf`. Enabled with `DUYDAS_PERF=1`; otherwise inert.

use std::time::Instant;

/// Knows when the process started.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Probe {
    started: Instant,
}

impl Probe {
    pub(crate) fn from_env() -> Option<Self> {
        std::env::var_os("DUYDAS_PERF").map(|_| Self {
            started: Instant::now(),
        })
    }

    /// Reports the first frame on screen.
    pub(crate) fn first_present(self) {
        let ms = self.started.elapsed().as_secs_f64() * 1000.0;
        #[allow(
            clippy::print_stdout,
            reason = "machine-readable marker parsed by xtask perf"
        )]
        {
            println!("duydas-perf first_present_ms={ms:.1}");
        }
    }
}
