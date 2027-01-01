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

/// Windows would take a library of its own from beside the program first, as from a folder with
/// downloads.
#[cfg(all(windows, target_env = "msvc", target_pointer_width = "64"))]
#[test]
fn libraries_come_from_the_directory_of_windows() {
    let program = std::fs::read(std::env::current_exe().expect("a path")).expect("this program");
    let word = |at: usize| u16::from_le_bytes([program[at], program[at + 1]]) as usize;
    let long = |at: usize| word(at) | word(at + 2) << 16;
    let header = long(0x3c);
    let (sections, optional) = (word(header + 6), header + 24);
    // The eleventh directory says where the configuration for loading is, once it is loaded.
    let config = long(optional + 112 + 10 * 8);
    let first = optional + word(header + 20);
    let section = (0..sections)
        .map(|number| first + number * 40)
        .find(|at| (long(at + 12)..long(at + 12) + long(at + 16)).contains(&config))
        .expect("a section with it");
    let config = config - long(section + 12) + long(section + 20);
    // `DependentLoadFlags` has to be `LOAD_LIBRARY_SEARCH_SYSTEM32`.
    assert_eq!(word(config + 78), 0x800);
}
