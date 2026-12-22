//! How long a password check takes on this computer, by its cost (ADR 0068):
//!
//! ```text
//! cargo run --release -p duydas-sys --example password
//! ```

#![allow(clippy::print_stdout)]

use std::time::Instant;

use duydas_sys::crypto::password::{Cost, hash, verify};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The first five are those that OWASP names as equally strong and as the least there should be.
    for (memory_kib, passes) in [
        (47104, 1),
        (19456, 2),
        (12288, 3),
        (9216, 4),
        (7168, 5),
        (65536, 2),
        (65536, 3),
    ] {
        let cost = Cost { memory_kib, passes };
        let stored = hash(b"a password", cost)?;
        let mut times: Vec<_> = (0..21)
            .map(|_| {
                let start = Instant::now();
                assert_eq!(verify(&stored, b"another", cost), Ok(false));
                start.elapsed()
            })
            .collect();
        times.sort_unstable();
        println!(
            "{:5.1} MiB, {passes} passes: median {:6.1} ms, longest {:6.1} ms",
            f64::from(memory_kib) / 1024.0,
            times[10].as_secs_f64() * 1e3,
            times[20].as_secs_f64() * 1e3,
        );
    }
    Ok(())
}
