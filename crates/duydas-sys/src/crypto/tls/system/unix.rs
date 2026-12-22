//! The authorities that a Linux distribution keeps in a file.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Where they are, as Go's `crypto/x509` looks for them too.
const FILES: [&str; 6] = [
    // Debian, Ubuntu, Gentoo.
    "/etc/ssl/certs/ca-certificates.crt",
    // RHEL, older Fedora.
    "/etc/pki/tls/certs/ca-bundle.crt",
    // openSUSE.
    "/etc/ssl/ca-bundle.pem",
    // OpenELEC.
    "/etc/pki/tls/cacert.pem",
    // RHEL from 7.
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    // Alpine.
    "/etc/ssl/cert.pem",
];

/// The system's authorities in PEM, if there are any.
#[cfg(all(unix, not(target_os = "macos")))]
pub(in super::super) fn authorities() -> Option<Vec<u8>> {
    let files = FILES.map(PathBuf::from);
    first(std::env::var_os("SSL_CERT_FILE").as_deref(), &files)
}

/// The file that the user names, and no other then. Otherwise, the first that
/// can be read.
fn first(named: Option<&OsStr>, files: &[PathBuf]) -> Option<Vec<u8>> {
    match named.filter(|name| !name.is_empty()) {
        Some(name) => read(Path::new(name)),
        None => files.iter().find_map(|file| read(file)),
    }
}

fn read(file: &Path) -> Option<Vec<u8>> {
    fs::read(file).ok().filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_file_there_is_counts_unless_one_is_named() {
        let folder = std::env::temp_dir().join(format!("duydas-roots-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("a folder");
        let file = |name: &str, text: &str| {
            let path = folder.join(name);
            fs::write(&path, text).expect("written");
            path
        };
        let files = [
            folder.join("missing"),
            file("empty", ""),
            file("first", "one"),
            file("second", "two"),
        ];
        let named = file("named", "mine");
        assert_eq!(first(None, &files).as_deref(), Some(&b"one"[..]));
        assert_eq!(first(Some(OsStr::new("")), &files), first(None, &files));
        let mine = first(Some(named.as_os_str()), &files);
        assert_eq!(mine.as_deref(), Some(&b"mine"[..]));
        // One that is not there is not replaced by another behind the user's back.
        assert_eq!(first(Some(files[0].as_os_str()), &files), None);
        assert_eq!(first(None, &files[..2]), None);
        assert!(FILES.iter().all(|file| file.starts_with("/etc/")));
        fs::remove_dir_all(&folder).expect("removed");
    }
}
