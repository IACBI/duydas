use super::*;
use std::sync::Arc;
use std::thread;

fn hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "whole bytes");
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex digits"))
        .collect()
}

#[test]
fn the_library_is_the_vendored_release() {
    assert_eq!(version(), "Mbed TLS 4.1.2");
}

#[test]
fn sha1_hashes_as_the_standard_does() {
    // RFC 3174, section 7.3, and the hash of nothing.
    let block = "0123456701234567012345670123456701234567012345670123456701234567".repeat(10);
    for (message, hash) in [
        ("", "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
        ("abc", "a9993e364706816aba3e25717850c26c9cd0d89d"),
        (
            "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1",
        ),
        (&block, "dea356a2cddd90c7a7ecedc5ebb563934f460452"),
    ] {
        let expected = hex(hash);
        assert_eq!(sha1(message.as_bytes()).expect("a hash")[..], expected[..]);
    }
}

#[test]
fn sha256_hashes_as_the_standard_does() {
    // FIPS 180-2, appendix B, and the hash of nothing.
    for (message, hash) in [
        (
            "",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
    ] {
        let expected = hex(hash);
        assert_eq!(
            sha256(message.as_bytes()).expect("a hash")[..],
            expected[..]
        );
    }
}

#[test]
fn hmac_sha256_gives_the_tags_of_rfc_4231() {
    let cases: [(&[u8], &[u8], &str); 4] = [
        (
            &[0x0b; 20],
            b"Hi There",
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7",
        ),
        (
            b"Jefe",
            b"what do ya want for nothing?",
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
        ),
        (
            &[0xaa; 20],
            &[0xdd; 50],
            "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe",
        ),
        (
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
        ),
    ];
    for (key, data, digest) in cases {
        let hmac = HmacSha256::new(key).expect("a key");
        let tag = hmac.tag(&[data]).expect("a tag");
        assert_eq!(tag[..], hex(digest)[..]);
        assert_eq!(hmac.tag(&[&data[..3], &data[3..]]), Ok(tag));
        assert_eq!(hmac.verify(&[data], &tag), Ok(()));
        for at in 0..tag.len() {
            let mut wrong = tag;
            wrong[at] ^= 1;
            assert_eq!(hmac.verify(&[data], &wrong), Err(Error::BadTag));
        }
        assert_eq!(hmac.verify(&[b"other"], &tag), Err(Error::BadTag));
    }
}

#[test]
fn pbkdf2_derives_as_in_rfc_7914() {
    // RFC 7914 section 11, the first 32 bytes.
    for (password, salt, iterations, derived) in [
        (
            "passwd",
            "salt",
            1,
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc",
        ),
        (
            "Password",
            "NaCl",
            80_000,
            "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56",
        ),
    ] {
        let output = pbkdf2_sha256(password.as_bytes(), salt.as_bytes(), iterations);
        assert_eq!(output.expect("32 bytes")[..], hex(derived)[..]);
    }
    assert_eq!(pbkdf2_sha256(b"a", b"b", 0), Err(Error::InvalidArgument));
}

/// RFC 2202, section 3: key, data, digest.
fn rfc_2202() -> Vec<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    [
        (
            vec![0x0b; 20],
            b"Hi There".to_vec(),
            "b617318655057264e28bc0b6fb378c8ef146be00",
        ),
        (
            b"Jefe".to_vec(),
            b"what do ya want for nothing?".to_vec(),
            "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79",
        ),
        (
            vec![0xaa; 20],
            vec![0xdd; 50],
            "125d7342b9ac11cd91a39af48aa17b4f63f175d3",
        ),
        (
            (1..=25).collect(),
            vec![0xcd; 50],
            "4c9007f4026250c6bc8414f9bf50c86c2d7235da",
        ),
        (
            vec![0x0c; 20],
            b"Test With Truncation".to_vec(),
            "4c1a03424b55e07fe7f27be1d58bb9324a9a5a04",
        ),
        (
            vec![0xaa; 80],
            b"Test Using Larger Than Block-Size Key - Hash Key First".to_vec(),
            "aa4ae5e15272d00e95705637ce8a3b55ed402112",
        ),
        (
            vec![0xaa; 80],
            b"Test Using Larger Than Block-Size Key and Larger Than One Block-Size Data".to_vec(),
            "e8e99d0f45237d786d6bbaa7965c7808bbff1a91",
        ),
    ]
    .into_iter()
    .map(|(key, data, digest)| (key, data, hex(digest)))
    .collect()
}

#[test]
fn hmac_sha1_gives_the_tags_of_rfc_2202() {
    for (key, data, digest) in rfc_2202() {
        let hmac = HmacSha1::new(&key).expect("a key");
        assert_eq!(hmac.tag(&[&data]).expect("a tag").as_slice(), digest);
        hmac.verify(&[&data], &digest).expect("its own tag");
    }
}

#[test]
fn a_message_in_parts_is_tagged_as_one() {
    for (key, data, digest) in rfc_2202() {
        let hmac = HmacSha1::new(&key).expect("a key");
        for a in 0..=data.len() {
            for b in a..=data.len() {
                let parts: [&[u8]; 3] = [&data[..a], &data[a..b], &data[b..]];
                assert_eq!(hmac.tag(&parts).expect("a tag").as_slice(), digest);
                hmac.verify(&parts, &digest).expect("the tag of the whole");
            }
        }
    }
    let hmac = HmacSha1::new(b"key").expect("a key");
    let empty = hmac.tag(&[]).expect("the tag of nothing");
    assert_eq!(hmac.tag(&[b"", b""]).expect("a tag"), empty);
    let full: [&[u8]; MAX_PARTS] = [b"a"; MAX_PARTS];
    assert!(hmac.tag(&full).is_ok());
    let over: [&[u8]; MAX_PARTS + 1] = [b"a"; MAX_PARTS + 1];
    assert_eq!(hmac.tag(&over), Err(Error::InvalidArgument));
    assert_eq!(hmac.verify(&over, &[0; 20]), Err(Error::InvalidArgument));
}

#[test]
fn tags_are_cut_to_their_length() {
    // RFC 2202's test case 5 gives its digest cut to 96 bits too.
    let hmac = HmacSha1::new(&[0x0c; 20]).expect("a key");
    let data: &[u8] = b"Test With Truncation";
    let mut tag = [0; 12];
    hmac.sign(&[data], &mut tag).expect("a tag");
    assert_eq!(tag.as_slice(), hex("4c1a03424b55e07fe7f27be1"));
    let whole = hmac.tag(&[data]).expect("a tag");
    for length in HmacSha1::SHORTEST_TAG..=HmacSha1::TAG {
        let mut tag = vec![0; length];
        hmac.sign(&[data], &mut tag).expect("a tag");
        assert_eq!(tag, whole[..length], "{length} bytes");
        hmac.verify(&[data], &whole[..length])
            .expect("the whole tag's first bytes");
    }
    for length in [0, 1, 3, 21, 32] {
        let mut tag = vec![0; length];
        assert_eq!(hmac.sign(&[data], &mut tag), Err(Error::InvalidArgument));
        assert_eq!(hmac.verify(&[data], &tag), Err(Error::InvalidArgument));
    }
}

#[test]
fn a_tag_verifies_for_its_message_and_key_alone() {
    let hmac = HmacSha1::new(b"a password of the session").expect("a key");
    let message: &[u8] = b"a STUN binding request, say";
    let tag = hmac.tag(&[message]).expect("a tag");
    for length in [HmacSha1::TAG, 10, 4] {
        for i in 0..length * 8 {
            let mut changed = tag[..length].to_vec();
            changed[i / 8] ^= 1 << (i % 8);
            assert_eq!(hmac.verify(&[message], &changed), Err(Error::BadTag));
        }
    }
    for i in 0..message.len() * 8 {
        let mut changed = message.to_vec();
        changed[i / 8] ^= 1 << (i % 8);
        assert_eq!(hmac.verify(&[&changed], &tag), Err(Error::BadTag));
    }
    let other = HmacSha1::new(b"a password of the session.").expect("a key");
    assert_eq!(other.verify(&[message], &tag), Err(Error::BadTag));
    assert_eq!(hmac.verify(&[message, b"x"], &tag), Err(Error::BadTag));
}

#[test]
fn hmac_keys_are_1_to_8191_bytes() {
    assert_eq!(HmacSha1::new(&[]).err(), Some(Error::InvalidArgument));
    for length in [1, 64, 65, 8191] {
        assert!(HmacSha1::new(&vec![9; length]).is_ok(), "{length} bytes");
    }
    assert!(HmacSha1::new(&vec![9; 8192]).is_err());
}

/// NIST SP 800-38A, F.5.1 and F.5.5: CTR-AES128 and CTR-AES256, four blocks from one counter.
fn sp_800_38a() -> Vec<(Vec<u8>, Vec<u8>)> {
    [
        (
            "2b7e151628aed2a6abf7158809cf4f3c",
            "874d6191b620e3261bef6864990db6ce9806f66b7970fdff8617187bb9fffdff\
             5ae4df3edbd5d35e5b4f09020db03eab1e031dda2fbe03d1792170a0f3009cee",
        ),
        (
            "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4",
            "601ec313775789a5b7a7f504bbf3d228f443e3ca4d62b59aca84e990cacaf5c5\
             2b0930daa23de94ce87017ba2d84988ddfc9c58db67aada613c2dd08457941a6",
        ),
    ]
    .into_iter()
    .map(|(key, ciphertext)| (hex(key), hex(ciphertext)))
    .collect()
}

const SP_800_38A_COUNTER: &str = "f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff";
const SP_800_38A_PLAINTEXT: &str = "6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51\
     30c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710";

fn counter(text: &str) -> [u8; 16] {
    hex(text).try_into().expect("16 bytes")
}

#[test]
fn aes_ctr_gives_the_ciphertexts_of_sp_800_38a() {
    let plaintext = hex(SP_800_38A_PLAINTEXT);
    let start = counter(SP_800_38A_COUNTER);
    for (key, expected) in sp_800_38a() {
        let aes = AesCtr::new(&key).expect("a key");
        let mut ciphertext = vec![0; plaintext.len()];
        aes.apply(&start, &plaintext, &mut ciphertext)
            .expect("encrypted");
        assert_eq!(ciphertext, expected);
        let mut back = vec![0; plaintext.len()];
        aes.apply(&start, &ciphertext, &mut back)
            .expect("decrypted");
        assert_eq!(back, plaintext);
        // Any length, whole blocks or not, is the start of the same key stream.
        for length in 0..=plaintext.len() {
            let mut part = vec![0; length];
            aes.apply(&start, &plaintext[..length], &mut part)
                .expect("encrypted");
            assert_eq!(part, expected[..length], "{length} bytes");
        }
    }
}

#[test]
fn the_counter_carries_across_bytes() {
    // F.5.1's counter block ends in ff, so its second block's counter (…fdff00) already carries
    // one byte; one ending in ff ff carries two, as one big-endian number.
    let (key, _) = &sp_800_38a()[0];
    let aes = AesCtr::new(key).expect("a key");
    let mut start = [0x11; 16];
    start[14] = 0xff;
    start[15] = 0xff;
    let mut next = start;
    next[13] = 0x12;
    next[14] = 0;
    next[15] = 0;
    let zeros = [0; 32];
    let mut two = [0; 32];
    aes.apply(&start, &zeros, &mut two).expect("a key stream");
    let mut second = [0; 16];
    aes.apply(&next, &zeros[..16], &mut second)
        .expect("a key stream");
    assert_eq!(two[16..], second);
}

#[test]
fn aes_keys_are_16_24_or_32_bytes() {
    for length in [16, 24, 32] {
        assert!(AesCtr::new(&vec![7; length]).is_ok(), "{length} bytes");
        assert!(AesGcm::new(&vec![7; length]).is_ok(), "{length} bytes");
    }
    for length in [0, 1, 15, 17, 31, 33, 64] {
        assert!(AesCtr::new(&vec![7; length]).is_err(), "{length} bytes");
        assert!(AesGcm::new(&vec![7; length]).is_err(), "{length} bytes");
    }
}

#[test]
fn counter_mode_wants_an_output_as_long_as_its_input() {
    let aes = AesCtr::new(&[1; 16]).expect("a key");
    let mut short = [0; 15];
    assert_eq!(
        aes.apply(&[0; 16], &[0; 16], &mut short),
        Err(Error::InvalidArgument)
    );
    let mut long = [0; 17];
    assert_eq!(
        aes.apply(&[0; 16], &[0; 16], &mut long),
        Err(Error::InvalidArgument)
    );
}

/// The GCM specification (McGrew and Viega, 2005), test cases 2, 3, 4 and 16: key, nonce,
/// additional data, plaintext, ciphertext, tag.
fn gcm_cases() -> Vec<[Vec<u8>; 6]> {
    let plaintext = hex(
        "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
         1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255",
    );
    let key = hex("feffe9928665731c6d6a8f9467308308");
    let nonce = hex("cafebabefacedbaddecaf888");
    let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
    vec![
        [
            vec![0; 16],
            vec![0; 12],
            vec![],
            vec![0; 16],
            hex("0388dace60b6a392f328c2b971b2fe78"),
            hex("ab6e47d42cec13bdf53a67b21257bddf"),
        ],
        [
            key.clone(),
            nonce.clone(),
            vec![],
            plaintext.clone(),
            hex(
                "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e\
                 21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091473f5985",
            ),
            hex("4d5c2af327cd64a62cf35abd2ba6fab4"),
        ],
        [
            key.clone(),
            nonce.clone(),
            aad.clone(),
            plaintext[..60].to_vec(),
            hex(
                "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e\
                 21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091",
            ),
            hex("5bc94fbc3221a5db94fae95ae7121a47"),
        ],
        [
            [key.as_slice(), key.as_slice()].concat(),
            nonce,
            aad,
            plaintext[..60].to_vec(),
            hex(
                "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
                 8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662",
            ),
            hex("76fc6ece0f4e1768cddf8853bb2d551b"),
        ],
    ]
}

fn nonce(bytes: &[u8]) -> [u8; AesGcm::NONCE] {
    bytes.try_into().expect("12 bytes")
}

#[test]
fn aes_gcm_gives_the_ciphertexts_and_tags_of_its_specification() {
    for [key, nonce_, aad, plaintext, ciphertext, tag] in gcm_cases() {
        let gcm = AesGcm::new(&key).expect("a key");
        let mut sealed = vec![0; plaintext.len() + AesGcm::TAG];
        let written = gcm
            .seal(&nonce(&nonce_), &aad, &plaintext, &mut sealed)
            .expect("sealed");
        assert_eq!(written, sealed.len());
        assert_eq!(sealed[..plaintext.len()], ciphertext);
        assert_eq!(sealed[plaintext.len()..], tag);
        let mut opened = vec![0; plaintext.len()];
        let written = gcm
            .open(&nonce(&nonce_), &aad, &sealed, &mut opened)
            .expect("opened");
        assert_eq!(written, plaintext.len());
        assert_eq!(opened, plaintext);
    }
}

#[test]
fn aes_gcm_opens_nothing_that_was_changed() {
    let [key, nonce_, aad, plaintext, ..] = gcm_cases().swap_remove(2);
    let gcm = AesGcm::new(&key).expect("a key");
    let mut sealed = vec![0; plaintext.len() + AesGcm::TAG];
    gcm.seal(&nonce(&nonce_), &aad, &plaintext, &mut sealed)
        .expect("sealed");
    let refused = |nonce_: &[u8], aad: &[u8], sealed: &[u8]| {
        let mut opened = vec![0xa5; plaintext.len()];
        assert_eq!(
            gcm.open(&nonce(nonce_), aad, sealed, &mut opened),
            Err(Error::BadTag)
        );
        assert!(
            opened.iter().all(|&b| b == 0),
            "nothing of the plaintext is left"
        );
    };
    for i in 0..sealed.len() * 8 {
        let mut changed = sealed.clone();
        changed[i / 8] ^= 1 << (i % 8);
        refused(&nonce_, &aad, &changed);
    }
    for i in 0..aad.len() * 8 {
        let mut changed = aad.clone();
        changed[i / 8] ^= 1 << (i % 8);
        refused(&nonce_, &changed, &sealed);
    }
    for i in 0..nonce_.len() * 8 {
        let mut changed = nonce_.clone();
        changed[i / 8] ^= 1 << (i % 8);
        refused(&changed, &aad, &sealed);
    }
    refused(&nonce_, &aad[1..], &sealed);
    let other = AesGcm::new(&[0; 16]).expect("a key");
    let mut opened = vec![0xa5; plaintext.len()];
    assert_eq!(
        other.open(&nonce(&nonce_), &aad, &sealed, &mut opened),
        Err(Error::BadTag)
    );
    assert!(opened.iter().all(|&b| b == 0));
}

/// A nonce for tests that any nonce serves.
fn random_nonce() -> [u8; AesGcm::NONCE] {
    let mut nonce = [0; AesGcm::NONCE];
    fill_random(&mut nonce).expect("random bytes");
    nonce
}

#[test]
fn aes_gcm_wants_room_for_its_output() {
    let gcm = AesGcm::new(&[3; 16]).expect("a key");
    let nonce = random_nonce();
    let plaintext = [9; 40];
    let mut short = [0; 40 + AesGcm::TAG - 1];
    assert_eq!(
        gcm.seal(&nonce, b"", &plaintext, &mut short),
        Err(Error::BufferTooSmall)
    );
    let mut sealed = [0; 40 + AesGcm::TAG];
    gcm.seal(&nonce, b"", &plaintext, &mut sealed)
        .expect("sealed");
    let mut short = [0; 39];
    assert_eq!(
        gcm.open(&nonce, b"", &sealed, &mut short),
        Err(Error::BufferTooSmall)
    );
    // Too short to hold a tag at all.
    let mut opened = [0; 16];
    assert!(
        gcm.open(&nonce, b"", &sealed[..AesGcm::TAG - 1], &mut opened)
            .is_err()
    );
    // An empty plaintext still gets its tag.
    let mut tag = [0; AesGcm::TAG];
    assert_eq!(gcm.seal(&nonce, b"aad", b"", &mut tag), Ok(AesGcm::TAG));
    assert_eq!(gcm.open(&nonce, b"aad", &tag, &mut []), Ok(0));
}

#[test]
fn wipe_leaves_zeros() {
    let mut secret = [0x5a_u8; 37];
    wipe(&mut secret);
    assert_eq!(secret, [0; 37]);
    wipe(&mut []);
}

#[test]
fn random_bytes_are_random() {
    let mut a = [0u8; 4096];
    let mut b = [0u8; 4096];
    fill_random(&mut a).expect("random bytes");
    fill_random(&mut b).expect("random bytes");
    assert_ne!(a, b);
    // Each bit is set about half the time: 32768 bits, so 16384 ± 6 standard deviations (90.5),
    // which chance alone misses once in 500 million runs.
    let ones: u32 = a.iter().map(|byte| byte.count_ones()).sum();
    assert!((15_841..=16_927).contains(&ones), "{ones} bits set");
    // Longer than one request to the generator, and nothing at all.
    let mut long = vec![0u8; 1 << 20];
    fill_random(&mut long).expect("random bytes");
    assert!(long.chunks(4096).all(|chunk| chunk.iter().any(|&b| b != 0)));
    // Each byte value turns up, 4096 times on average: missing one is beyond chance.
    let mut seen = [false; 256];
    for &byte in &long {
        seen[byte as usize] = true;
    }
    assert!(seen.iter().all(|&s| s));
    fill_random(&mut []).expect("nothing");
}

#[test]
fn keys_are_used_from_many_threads_at_once() {
    let (key, data, digest) = rfc_2202().swap_remove(6);
    let shared = Arc::new(HmacSha1::new(&key).expect("a key"));
    let [gcm_key, nonce_, aad, plaintext, ciphertext, tag] = gcm_cases().swap_remove(3);
    let gcm = Arc::new(AesGcm::new(&gcm_key).expect("a key"));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let (shared, gcm) = (Arc::clone(&shared), Arc::clone(&gcm));
            let (key, data, digest) = (key.clone(), data.clone(), digest.clone());
            let (nonce_, aad, plaintext) = (nonce_.clone(), aad.clone(), plaintext.clone());
            let expected = [ciphertext.as_slice(), tag.as_slice()].concat();
            thread::spawn(move || {
                let mut random = [0; 32];
                for _ in 0..200 {
                    assert_eq!(shared.tag(&[&data]).expect("a tag").as_slice(), digest);
                    let own = HmacSha1::new(&key).expect("a key");
                    assert_eq!(own.tag(&[&data]).expect("a tag").as_slice(), digest);
                    let mut sealed = vec![0; expected.len()];
                    gcm.seal(&nonce(&nonce_), &aad, &plaintext, &mut sealed)
                        .expect("sealed");
                    assert_eq!(sealed, expected);
                    fill_random(&mut random).expect("random bytes");
                    // Counted under the lock the other threads import and drop keys under.
                    keys_in_use().expect("the count");
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("the thread finished");
    }
}

#[test]
fn keys_move_and_are_shared_between_threads() {
    fn send_and_sync<T: Send + Sync>() {}
    send_and_sync::<HmacSha1>();
    send_and_sync::<AesCtr>();
    send_and_sync::<AesGcm>();
}

/// What protecting one voice packet costs: a 12-byte RTP header and 160 bytes of Opus (20 ms at
/// 64 kbit/s). `cargo test -p duydas-sys --release --lib crypto -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a test"]
fn cost() {
    let header = [0x80u8; 12];
    let payload = [0x5au8; 160];
    let ctr = AesCtr::new(&[1; 16]).expect("a key");
    let hmac = HmacSha1::new(&[2; 20]).expect("a key");
    let gcm = AesGcm::new(&[3; 16]).expect("a key");
    let measure = |name: &str, run: &mut dyn FnMut()| {
        let mut times: Vec<_> = (0..20_000)
            .map(|_| {
                let start = std::time::Instant::now();
                run();
                start.elapsed()
            })
            .collect();
        times.sort();
        let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
        eprintln!("{name}: median {:?}, p99 {:?}", at(0.5), at(0.99));
    };
    let mut encrypted = [0u8; 160];
    let mut tag = [0u8; 10];
    measure("AES-128-CM with HMAC-SHA-1-80", &mut || {
        ctr.apply(&[0; 16], &payload, &mut encrypted)
            .expect("encrypted");
        hmac.sign(&[&header, &encrypted, &[0; 4]], &mut tag)
            .expect("a tag");
    });
    let mut sealed = [0u8; 160 + AesGcm::TAG];
    let nonce = random_nonce();
    measure("AEAD-AES-128-GCM", &mut || {
        gcm.seal(&nonce, &header, &payload, &mut sealed)
            .expect("sealed");
    });
    let stun = [0x11u8; 100];
    measure("a STUN message's HMAC-SHA-1", &mut || {
        hmac.tag(&[&stun]).expect("a tag");
    });
    let mut id = [0u8; 12];
    measure("a transaction id's 12 random bytes", &mut || {
        fill_random(&mut id).expect("random bytes");
    });
    measure("importing and dropping a key", &mut || {
        drop(AesGcm::new(&[4; 16]).expect("a key"));
    });
}
