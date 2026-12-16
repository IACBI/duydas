//! Keys are destroyed when dropped. In a test binary of its own, so that no other test holds keys
//! while this one counts them.

use duydas_sys::crypto::{AesCtr, AesGcm, HmacSha1, keys_in_use};

#[test]
fn dropped_keys_leave_the_library() {
    let count = || keys_in_use().expect("the count");
    let before = count();
    let hmacs: Vec<_> = (0..100)
        .map(|i| HmacSha1::new(&[i as u8 + 1; 20]).expect("a key"))
        .collect();
    let ctrs: Vec<_> = (0..100)
        .map(|i| AesCtr::new(&[i as u8; 16]).expect("a key"))
        .collect();
    let mut gcms: Vec<_> = (0..100)
        .map(|i| AesGcm::new(&[i as u8; 32]).expect("a key"))
        .collect();
    assert_eq!(count(), before + 300);
    gcms.truncate(40);
    assert_eq!(count(), before + 240);
    drop(hmacs);
    drop(ctrs);
    assert_eq!(count(), before + 40);
    drop(gcms);
    assert_eq!(count(), before);
    // A key that is refused is never held.
    assert!(AesGcm::new(&[0; 17]).is_err());
    assert!(HmacSha1::new(&[]).is_err());
    assert_eq!(count(), before);
}
