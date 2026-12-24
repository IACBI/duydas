use super::*;

/// Where the tests may use the store of whoever runs them, as in CI.
fn allowed() -> bool {
    std::env::var_os("DUYDAS_TEST_KEYCHAIN").is_some()
}

#[test]
fn the_systems_own_store_keeps_a_secret() {
    if !allowed() {
        return;
    }
    let account = format!("test {}", std::process::id());
    let mut place = Keychain::new("Duydaş test", &account);
    let mut other = Keychain::new("Duydaş test", &format!("{account} other"));
    place.clear().expect("the store works");
    assert_eq!(place.load(), Ok(None));
    // There is nothing to delete.
    place.clear().expect("the store works");

    let longest = "ş".repeat(LONGEST / 2);
    for secret in ["first\nline", "", longest.as_str(), "last"] {
        place.save(secret).expect("saved");
        // As the next start of the app finds it.
        let mut again = Keychain::new("Duydaş test", &account);
        let kept = (!secret.is_empty()).then(|| secret.as_bytes().to_vec());
        assert_eq!(again.load(), Ok(kept));
    }
    assert_eq!(other.load(), Ok(None));
    other.save("other").expect("saved");
    place.clear().expect("deleted");
    assert_eq!(place.load(), Ok(None));
    assert_eq!(other.load(), Ok(Some(b"other".to_vec())));
    other.clear().expect("deleted");
}

#[test]
fn a_secret_that_is_too_long_is_refused() {
    let mut place = Keychain::new("Duydaş test", "too long");
    let long = "x".repeat(LONGEST + 1);
    assert_eq!(place.save(&long), Err(Error::TooLong));
}
