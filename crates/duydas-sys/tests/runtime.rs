//! What a program needs of the system that it is copied to.

/// `VCRUNTIME140.dll` is not part of Windows. The C libraries have to go without it as well, and a
/// `RUSTFLAGS` in the environment would take the place of `.cargo/config.toml`.
#[cfg(all(windows, target_env = "msvc"))]
#[test]
fn windows_has_all_that_a_program_needs() {
    // So that the libraries are in this program.
    duydas_sys::crypto::fill_random(&mut [0; 16]).expect("random bytes");
    let program = std::fs::read(std::env::current_exe().expect("a path")).expect("this program");
    for library in ["vcruntime", "msvcp"] {
        // Put together here, so that this program does not have the name for that reason.
        let name = format!("{library}{}.dll\0", 140);
        let found =
            (program.windows(name.len())).any(|part| part.eq_ignore_ascii_case(name.as_bytes()));
        assert!(!found, "it needs {library}140.dll");
    }
}
