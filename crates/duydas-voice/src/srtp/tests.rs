use super::*;
use crate::rtp::{self, Form, Header};
use crate::testing::Rng;

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    assert!(digits.len().is_multiple_of(2), "whole bytes");
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("ascii"), 16).expect("hex"))
        .collect()
}

/// A master key and salt for `profile`, drawn from `seed`.
fn master(profile: Profile, seed: u64) -> (Vec<u8>, Vec<u8>) {
    let mut rng = Rng(seed);
    let key = (0..profile.key_length())
        .map(|_| rng.next() as u8)
        .collect();
    let salt = (0..profile.salt_length())
        .map(|_| rng.next() as u8)
        .collect();
    (key, salt)
}

/// The two ends of one direction, under one master key.
fn pair(profile: Profile, seed: u64) -> (Outbound, Inbound) {
    let (key, salt) = master(profile, seed);
    (
        Outbound::new(profile, &key, &salt).expect("a sender"),
        Inbound::new(profile, &key, &salt).expect("a receiver"),
    )
}

/// An RTP packet with two contributing sources and a header extension, so that the header is
/// longer than the fixed one.
fn rtp(sequence: u16, ssrc: u32, payload: &[u8]) -> Vec<u8> {
    let header = Header {
        marker: false,
        payload_type: 111,
        sequence,
        timestamp: u32::from(sequence) * 960,
        ssrc,
    };
    let mut out = Vec::new();
    rtp::write(
        &header,
        &[7, 8],
        &[(1, &[0x9f])],
        Form::OneByte,
        payload,
        &mut out,
    )
    .expect("written");
    out
}

/// An RTCP receiver report from `ssrc`, with `rest` after it as more of the compound packet.
fn rtcp(ssrc: u32, rest: &[u8]) -> Vec<u8> {
    let mut out = vec![0x80, 201, 0, 1];
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(rest);
    out
}

fn protect(sender: &mut Outbound, packet: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    sender.protect_rtp(packet, &mut out).expect("protected");
    out
}

fn protect_rtcp(sender: &mut Outbound, packet: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    sender.protect_rtcp(packet, &mut out).expect("protected");
    out
}

fn unprotect(receiver: &mut Inbound, packet: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    receiver.unprotect_rtp(packet, &mut out).map(|()| out)
}

fn unprotect_rtcp(receiver: &mut Inbound, packet: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    receiver.unprotect_rtcp(packet, &mut out).map(|()| out)
}

#[test]
fn key_derivation_gives_rfc_3711s_keys() {
    // RFC 3711 B.3.
    let prf = AesCtr::new(&hex("E1F97A0D3E018BE0D64FA32C06DE4139")).expect("a key");
    let salt = hex("0EC675AD498AFEEBB6960B3AABE6");
    let mut encryption = [0; 16];
    prf_into(&prf, &salt, 0, &mut encryption).expect("derived");
    assert_eq!(encryption.to_vec(), hex("C61E7A93744F39EE10734AFE3FF7A087"));
    let mut session_salt = [0; 14];
    prf_into(&prf, &salt, 2, &mut session_salt).expect("derived");
    assert_eq!(session_salt.to_vec(), hex("30CBBC08863D8C85D49DB34A9AE1"));
    let mut authentication = [0; 20];
    prf_into(&prf, &salt, 1, &mut authentication).expect("derived");
    assert_eq!(
        authentication.to_vec(),
        hex("CEBE321F6FF7716B6FD4AB49AF256A15 6D38BAA4")
    );
}

#[test]
fn key_derivation_with_aes_256_gives_rfc_6188s_keys() {
    // RFC 6188 §7.2.
    let prf = AesCtr::new(&hex(
        "f0f04914b513f2763a1b1fa130f10e29 98f6f6e43e4309d1e622a0e332b9f1b6",
    ))
    .expect("a key");
    let salt = hex("3b04803de51ee7c96423ab5b78d2");
    let mut encryption = [0; 32];
    prf_into(&prf, &salt, 0, &mut encryption).expect("derived");
    assert_eq!(
        encryption.to_vec(),
        hex("5ba1064e30ec51613cad926c5a28ef73 1ec7fb397f70a960653caf06554cd8c4")
    );
    let mut session_salt = [0; 14];
    prf_into(&prf, &salt, 2, &mut session_salt).expect("derived");
    assert_eq!(session_salt.to_vec(), hex("fa31791685ca444a9e07c6c64e93"));
    let mut authentication = [0; 20];
    prf_into(&prf, &salt, 1, &mut authentication).expect("derived");
    assert_eq!(
        authentication.to_vec(),
        hex("fd9c32d39ed5fbb5a9dc96b30818454d1313dc05")
    );
}

/// libsrtp's packets (`test/srtp_driver.c`): an RTP packet from 0xcafebabe, and an RTCP one
/// with SRTCP index 1.
const LIBSRTP_RTP: &str = "800f1234decafbadcafebabe abababababababababababababababab";
const LIBSRTP_RTCP: &str = "81c8000bcafebabe abababababababababababababababab";

/// Protects libsrtp's packets as it does, and opens them again.
fn check_libsrtp(profile: Profile, key: &str, salt: &str, srtp: &str, srtcp: &str) {
    let (key, salt) = (hex(key), hex(salt));
    let mut sender = Outbound::new(profile, &key, &salt).expect("a sender");
    assert_eq!(protect(&mut sender, &hex(LIBSRTP_RTP)), hex(srtp));
    // libsrtp's packet is its second, with index 1.
    protect_rtcp(&mut sender, &hex(LIBSRTP_RTCP));
    assert_eq!(protect_rtcp(&mut sender, &hex(LIBSRTP_RTCP)), hex(srtcp));
    let mut receiver = Inbound::new(profile, &key, &salt).expect("a receiver");
    assert_eq!(unprotect(&mut receiver, &hex(srtp)), Ok(hex(LIBSRTP_RTP)));
    assert_eq!(
        unprotect_rtcp(&mut receiver, &hex(srtcp)),
        Ok(hex(LIBSRTP_RTCP))
    );
}

#[test]
fn aes_cm_with_hmac_sha1_80_gives_libsrtps_packets() {
    check_libsrtp(
        Profile::Aes128CmHmacSha1_80,
        "e1f97a0d3e018be0d64fa32c06de4139",
        "0ec675ad498afeebb6960b3aabe6",
        "800f1234decafbadcafebabe 4e55dc4ce79978d88ca4d215949d2402 b78d6acc99ea179b8dbb",
        "81c8000bcafebabe 7128035be487b9bdbef89041f977a5a8 80000001 993e08cd54d6c1230798",
    );
}

#[test]
fn aes_128_gcm_gives_libsrtps_packets() {
    // GCM's 96-bit salt, padded to the PRF's 112 bits as libsrtp pads it.
    check_libsrtp(
        Profile::AeadAes128Gcm,
        "000102030405060708090a0b0c0d0e0f",
        "a0a1a2a3a4a5a6a7a8a9aaab",
        "800f1234decafbadcafebabe c5002ede04cfdd2eb91159e0880aa06e d2976826f796b201df3131a127e8a392",
        "81c8000bcafebabe c98b8b5df0392a55852b6c21ac8e7025 c52c6fbea2b3b446ea31123ba88ce61e 80000001",
    );
}

#[test]
fn gcm_gives_rfc_7714s_packets() {
    // RFC 7714 §16 and §17 give session keys and salts, past the key derivation.
    let salt = || Secret(<[u8; 12]>::try_from(hex("517569642070726f2071756f")).expect("12 bytes"));
    let gcm = |key: &str| Transform::Gcm {
        cipher: AesGcm::new(&hex(key)).expect("a key"),
        salt: salt(),
    };
    let aes_128 = gcm("000102030405060708090a0b0c0d0e0f");
    let aes_256 = gcm("000102030405060708090a0b0c0d0e0f 101112131415161718191a1b1c1d1e1f");
    let rtp_packet = hex(
        "8040f17b8041f8d35501a0b2 47616c6c696120657374206f6d6e697320646976697361 \
         20696e2070617274657320747265 73",
    );
    let rtp_packet = &rtp_packet[..50];
    let (ssrc, index) = (0x5501_a0b2, 0xf17b);
    for (transform, expected) in [
        (
            &aes_128,
            "8040f17b8041f8d35501a0b2 f24de3a3fb34de6cacba861c9d7e4bcabe633bd50d294e6f42a5f47a \
             51c7d19b36de3adf8833899d7f27beb16a9152cf765ee4390cce",
        ),
        (
            &aes_256,
            "8040f17b8041f8d35501a0b2 32b1de78a822fe12ef9f78fa332e33aab18012389a58e2f3b50b2a02 \
             76ffae0f1ba63799b87b7aa3db36dfffd6b0f9bb7878d7a76c13",
        ),
    ] {
        let mut sealed = Vec::new();
        transform
            .seal(Kind::Rtp, rtp_packet, 12, ssrc, index, &mut sealed)
            .expect("sealed");
        assert_eq!(sealed, hex(expected));
        let mut opened = Vec::new();
        transform
            .open(Kind::Rtp, &sealed, 12, ssrc, index, &mut opened)
            .expect("opened");
        assert_eq!(opened, rtp_packet);
    }
    let rtcp_packet = hex(
        "81c8000d4d617273 4e5450314e54503252545020 0000042a0000e9304c756e61 \
         deadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
    );
    let (ssrc, index) = (0x4d61_7273, 0x05d4);
    let mut sealed = Vec::new();
    aes_128
        .seal(Kind::Rtcp, &rtcp_packet, 8, ssrc, index, &mut sealed)
        .expect("sealed");
    assert_eq!(
        sealed,
        hex(
            "81c8000d4d617273 63e94885dcdab67ca727d7662f6b7e99 7ff5c0f76c06f32dc676a5f1730d6fda \
             4ce09b4686303ded0bb9275bc84aa458 96cf4d2fc5abf87245d9eade 800005d4"
        )
    );
    let mut opened = Vec::new();
    aes_256
        .open(
            Kind::Rtcp,
            &hex("81c8000d4d617273 d50ae4d1f5ce5d304ba297e47d470c28 2c3ece5dbffe0a50a2eaa5c1110555be \
                  8415f658c61de0476f1b6fad1d1eb30c 4446839f57ff6f6cb26ac3be 800005d4"),
            8,
            ssrc,
            index,
            &mut opened,
        )
        .expect("opened");
    assert_eq!(opened, rtcp_packet);
}

#[test]
fn aes_256_gcm_derives_a_256_bit_key() {
    // No vector covers AES-256-GCM's key derivation: its keys must be those of the AES-256 PRF
    // (RFC 7714 §11), whose vector is above, all 32 bytes of the encryption key used.
    let (key, salt) = master(Profile::AeadAes256Gcm, 5);
    let keys = Keys::new(Profile::AeadAes256Gcm, &key, &salt).expect("keys");
    let prf = AesCtr::new(&key).expect("a key");
    for (transform, labels) in [(&keys.rtp, RTP_LABELS), (&keys.rtcp, RTCP_LABELS)] {
        let mut encryption = [0; 32];
        prf_into(&prf, &salt, labels, &mut encryption).expect("derived");
        let mut session_salt = [0; 12];
        prf_into(&prf, &salt, labels + 2, &mut session_salt).expect("derived");
        let by_hand = Transform::Gcm {
            cipher: AesGcm::new(&encryption).expect("a key"),
            salt: Secret(session_salt),
        };
        let packet = rtp(9, 0x0bad_cafe, b"a payload to seal");
        let (mut derived, mut expected) = (Vec::new(), Vec::new());
        transform
            .seal(Kind::Rtp, &packet, 28, 0x0bad_cafe, 9, &mut derived)
            .expect("sealed");
        by_hand
            .seal(Kind::Rtp, &packet, 28, 0x0bad_cafe, 9, &mut expected)
            .expect("sealed");
        assert_eq!(derived, expected);
    }
}

#[test]
fn every_profile_carries_packets_of_every_length() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, mut receiver) = pair(profile, seed as u64);
        let mut rng = Rng(seed as u64);
        for (sequence, length) in [0, 1, 15, 16, 17, 160, 1200, 1400].into_iter().enumerate() {
            let payload: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
            let packet = rtp(1000 + sequence as u16, 0x1234_5678, &payload);
            let header = packet.len() - length;
            let protected = protect(&mut sender, &packet);
            assert_eq!(protected.len(), packet.len() + profile.rtp_overhead());
            assert_eq!(
                protected[..header],
                packet[..header],
                "the header is in the clear"
            );
            if length >= 8 {
                assert_ne!(
                    protected[header..packet.len()],
                    payload[..],
                    "the payload is not"
                );
            }
            assert_eq!(unprotect(&mut receiver, &protected), Ok(packet));

            let report = rtcp(0x1234_5678, &payload);
            let protected = protect_rtcp(&mut sender, &report);
            assert_eq!(protected.len(), report.len() + profile.rtcp_overhead());
            assert_eq!(protected[..8], report[..8]);
            if length >= 8 {
                assert_ne!(protected[8..report.len()], report[8..], "the rest is not");
            }
            assert_eq!(unprotect_rtcp(&mut receiver, &protected), Ok(report));
        }
    }
}

#[test]
fn no_changed_bit_gets_through() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, mut receiver) = pair(profile, seed as u64);
        let packet = rtp(7, 0xabcd, b"twenty bytes of opus");
        let protected = protect(&mut sender, &packet);
        let report = rtcp(0xabcd, b"a report block's worth of bytes");
        let protected_report = protect_rtcp(&mut sender, &report);
        let mut out = vec![0x42];
        for bit in 0..protected.len() * 8 {
            let mut changed = protected.clone();
            changed[bit / 8] ^= 1 << (bit % 8);
            assert!(
                receiver.unprotect_rtp(&changed, &mut out).is_err(),
                "{profile:?}, bit {bit}"
            );
        }
        for bit in 0..protected_report.len() * 8 {
            let mut changed = protected_report.clone();
            changed[bit / 8] ^= 1 << (bit % 8);
            assert!(
                receiver.unprotect_rtcp(&changed, &mut out).is_err(),
                "{profile:?}, bit {bit}"
            );
        }
        assert_eq!(out, [0x42], "nothing written");
        assert!(
            receiver.rtp.is_empty() && receiver.rtcp.is_empty(),
            "no source started"
        );
        // None of them counted: the real packets still get through.
        assert_eq!(unprotect(&mut receiver, &protected), Ok(packet));
        assert_eq!(unprotect_rtcp(&mut receiver, &protected_report), Ok(report));
    }
}

#[test]
fn only_the_same_key_opens() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, _) = pair(profile, seed as u64);
        let (_, mut other) = pair(profile, seed as u64 + 100);
        let protected = protect(&mut sender, &rtp(1, 2, b"payload"));
        assert_eq!(
            unprotect(&mut other, &protected),
            Err(Error::Authentication)
        );
        let protected = protect_rtcp(&mut sender, &rtcp(2, b"report"));
        assert_eq!(
            unprotect_rtcp(&mut other, &protected),
            Err(Error::Authentication)
        );
    }
}

#[test]
fn bytes_changed_at_random_never_get_through() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, _) = pair(profile, seed as u64);
        let mut rng = Rng(seed as u64 + 7);
        for i in 0..400 {
            let protected = protect(&mut sender, &rtp(i, 9, &[i as u8; 40]));
            let protected_report = protect_rtcp(&mut sender, &rtcp(9, &[i as u8; 24]));
            // A receiver that has seen none of them, so only a forgery could be new to it.
            let (_, mut receiver) = pair(profile, seed as u64);
            for _ in 0..10 {
                let changed = rng.mutate(&protected);
                if changed != protected {
                    assert!(unprotect(&mut receiver, &changed).is_err());
                }
                let changed = rng.mutate(&protected_report);
                if changed != protected_report {
                    assert!(unprotect_rtcp(&mut receiver, &changed).is_err());
                }
            }
        }
    }
}

#[test]
fn replays_are_refused() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, mut receiver) = pair(profile, seed as u64);
        let packets: Vec<Vec<u8>> = (0..400)
            .map(|i| protect(&mut sender, &rtp(i, 5, b"x")))
            .collect();
        let open = |receiver: &mut Inbound, i: usize| unprotect(receiver, &packets[i]).map(|_| ());
        assert_eq!(open(&mut receiver, 10), Ok(()));
        assert_eq!(open(&mut receiver, 10), Err(Error::Replayed));
        // Late but new, within the window: once.
        assert_eq!(open(&mut receiver, 9), Ok(()));
        assert_eq!(open(&mut receiver, 9), Err(Error::Replayed));
        assert_eq!(open(&mut receiver, 300), Ok(()));
        let oldest = 300 - WINDOW as usize + 1;
        assert_eq!(open(&mut receiver, oldest), Ok(()));
        assert_eq!(
            open(&mut receiver, oldest - 1),
            Err(Error::Replayed),
            "behind the window"
        );
        assert_eq!(open(&mut receiver, 299), Ok(()));
        assert_eq!(open(&mut receiver, 300), Err(Error::Replayed));

        let reports: Vec<Vec<u8>> = (0..200)
            .map(|_| protect_rtcp(&mut sender, &rtcp(5, b"r")))
            .collect();
        let open =
            |receiver: &mut Inbound, i: usize| unprotect_rtcp(receiver, &reports[i]).map(|_| ());
        assert_eq!(open(&mut receiver, 150), Ok(()));
        assert_eq!(open(&mut receiver, 150), Err(Error::Replayed));
        assert_eq!(open(&mut receiver, 149), Ok(()));
        assert_eq!(
            open(&mut receiver, 150 - WINDOW as usize),
            Err(Error::Replayed)
        );
    }
}

#[test]
fn a_sender_protects_each_index_once() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, _) = pair(profile, seed as u64);
        protect(&mut sender, &rtp(5, 1, b"first"));
        let mut out = vec![1, 2, 3];
        // The same sequence number again would reuse the key stream: refused, whatever it holds.
        assert_eq!(
            sender.protect_rtp(&rtp(5, 1, b"other"), &mut out),
            Err(Error::Replayed)
        );
        assert_eq!(out, [1, 2, 3]);
        // So is one before the source's first, across zero: its index would be negative.
        protect(&mut sender, &rtp(3, 2, b"a"));
        assert_eq!(
            sender.protect_rtp(&rtp(65_533, 2, b"b"), &mut out),
            Err(Error::Replayed)
        );
        // Another source has its own indices.
        protect(&mut sender, &rtp(5, 3, b"first"));
    }
}

#[test]
fn the_rollover_counter_follows_the_sequence_number_round() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, mut receiver) = pair(profile, seed as u64);
        let sequences = [65_530, 65_534, 65_535, 0, 1, 2];
        let packets: Vec<(Vec<u8>, Vec<u8>)> = sequences
            .iter()
            .map(|&sequence| {
                let packet = rtp(sequence, 77, &[sequence as u8; 30]);
                (protect(&mut sender, &packet), packet)
            })
            .collect();
        // Reordered across the wrap, and with a gap: the receiver reckons each index.
        for i in [0, 3, 1, 4, 2, 5] {
            assert_eq!(
                unprotect(&mut receiver, &packets[i].0).as_ref(),
                Ok(&packets[i].1),
                "{profile:?} {i}"
            );
        }
        // After the wrap, sequence number 2 is index 2^16 + 2: a sender that never wrapped
        // protects it differently, and its packet does not get through.
        let (mut fresh, _) = pair(profile, seed as u64);
        let unwrapped = protect(&mut fresh, &packets[5].1);
        assert_ne!(unwrapped, packets[5].0);
        let (_, mut fresh_receiver) = pair(profile, seed as u64);
        for (protected, _) in &packets[..5] {
            unprotect(&mut fresh_receiver, protected).expect("accepted");
        }
        assert_eq!(
            unprotect(&mut fresh_receiver, &unwrapped),
            Err(Error::Authentication)
        );
    }
}

/// The first packets were lost, and the sequence numbers went round in them.
#[test]
fn a_source_is_heard_that_was_missed_before_its_numbers_went_round() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, mut receiver) = pair(profile, seed as u64);
        let mut say = |sequence| {
            let packet = rtp(sequence, 77, &[7; 30]);
            (protect(&mut sender, &packet), packet)
        };
        let lost = say(65_535);
        let first = say(3);
        let mut out = b"before".to_vec();
        receiver.unprotect_rtp(&first.0, &mut out).expect("taken");
        assert_eq!(out, [&b"before"[..], &first.1].concat());
        // It is the right index: a copy is noticed, what is late is taken, and it goes on.
        assert_eq!(unprotect(&mut receiver, &first.0), Err(Error::Replayed));
        assert_eq!(unprotect(&mut receiver, &lost.0), Ok(lost.1));
        let next = say(4);
        assert_eq!(unprotect(&mut receiver, &next.0), Ok(next.1));

        // Whatever is not from the sender still leaves nothing behind.
        let (mut other, _) = pair(profile, 99);
        let forged = protect(&mut other, &rtp(3, 78, &[7; 30]));
        let mut out = b"before".to_vec();
        let refused = receiver.unprotect_rtp(&forged, &mut out);
        assert_eq!(
            (refused, &out[..]),
            (Err(Error::Authentication), &b"before"[..])
        );
        assert_eq!(receiver.rtp.len(), 1);

        // So long after its numbers went round, it is not one that just began.
        let (_, mut receiver) = pair(profile, seed as u64);
        for sequence in [0x6000, 0x7fff] {
            say(sequence);
        }
        let late = say(0x8000).0;
        assert_eq!(unprotect(&mut receiver, &late), Err(Error::Authentication));
    }
}

#[test]
fn a_key_protects_no_more_than_it_may() {
    let window = Window::new(RTP_INDICES - 1);
    assert_eq!(window.estimate(0xffff), Ok(RTP_INDICES - 1));
    assert_eq!(window.estimate(0), Err(Error::KeyExhausted));

    // Through the packets: the last index a key may protect, and then none.
    for profile in Profile::ALL {
        let (mut sender, mut receiver) = pair(profile, 1);
        sender.rtp.insert(8, Window::new(RTP_INDICES - 2));
        receiver.rtp.insert(8, Window::new(RTP_INDICES - 2));
        let last = protect(&mut sender, &rtp(0xffff, 8, b"last"));
        assert_eq!(unprotect(&mut receiver, &last).map(|_| ()), Ok(()));
        let mut out = Vec::new();
        assert_eq!(
            sender.protect_rtp(&rtp(0, 8, b"over"), &mut out),
            Err(Error::KeyExhausted)
        );
        assert_eq!(
            receiver.unprotect_rtp(&last, &mut out),
            Err(Error::Replayed)
        );
        assert!(out.is_empty());
    }

    let (mut sender, _) = pair(Profile::AeadAes128Gcm, 1);
    sender.rtcp.insert(4, (RTCP_INDICES - 1) as u32);
    let last = protect_rtcp(&mut sender, &rtcp(4, b"last"));
    assert_eq!(last[last.len() - 4..], [0xff, 0xff, 0xff, 0xff]);
    let mut out = Vec::new();
    assert_eq!(
        sender.protect_rtcp(&rtcp(4, b"one more"), &mut out),
        Err(Error::KeyExhausted)
    );
    assert!(out.is_empty());
}

#[test]
fn a_key_is_spent_after_its_profiles_lifetime() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (rtp_lifetime, rtcp_lifetime) = profile.lifetime();
        let (mut sender, mut receiver) = pair(profile, seed as u64);
        // Counted over all sources, each kind apart, both ways.
        sender.keys.rtp_packets = rtp_lifetime - 1;
        sender.keys.rtcp_packets = rtcp_lifetime - 1;
        receiver.keys.rtp_packets = rtp_lifetime - 1;
        receiver.keys.rtcp_packets = rtcp_lifetime - 1;
        let packet = protect(&mut sender, &rtp(1, 1, b"last"));
        let report = protect_rtcp(&mut sender, &rtcp(2, b"last"));
        let mut out = Vec::new();
        assert_eq!(
            sender.protect_rtp(&rtp(2, 3, b"over"), &mut out),
            Err(Error::KeyExhausted)
        );
        assert_eq!(
            sender.protect_rtcp(&rtcp(4, b"over"), &mut out),
            Err(Error::KeyExhausted)
        );
        assert_eq!(unprotect(&mut receiver, &packet).map(|_| ()), Ok(()));
        assert_eq!(unprotect_rtcp(&mut receiver, &report).map(|_| ()), Ok(()));
        let (mut other, _) = pair(profile, seed as u64);
        let packet = protect(&mut other, &rtp(5, 6, b"over"));
        let report = protect_rtcp(&mut other, &rtcp(6, b"over"));
        assert_eq!(
            receiver.unprotect_rtp(&packet, &mut out),
            Err(Error::KeyExhausted)
        );
        assert_eq!(
            receiver.unprotect_rtcp(&report, &mut out),
            Err(Error::KeyExhausted)
        );
        assert!(out.is_empty());
    }
    assert_eq!(Profile::Aes128CmHmacSha1_80.lifetime(), (1 << 31, 1 << 31));
    assert_eq!(Profile::AeadAes128Gcm.lifetime(), (1 << 48, 1 << 31));
}

#[test]
fn srtcp_indices_count_up_from_zero_with_the_e_flag() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, _) = pair(profile, seed as u64);
        for expected in 0..3_u32 {
            let protected = protect_rtcp(&mut sender, &rtcp(6, b"report"));
            let at = match profile {
                Profile::Aes128CmHmacSha1_80 => protected.len() - 14,
                _ => protected.len() - 4,
            };
            assert_eq!(protected[at..at + 4], (ENCRYPTED | expected).to_be_bytes());
        }
        // Each source counts its own.
        let protected = protect_rtcp(&mut sender, &rtcp(7, b"report"));
        let at = match profile {
            Profile::Aes128CmHmacSha1_80 => protected.len() - 14,
            _ => protected.len() - 4,
        };
        assert_eq!(protected[at..at + 4], ENCRYPTED.to_be_bytes());
    }
}

#[test]
fn sources_are_kept_apart() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, mut receiver) = pair(profile, seed as u64);
        let a = protect(&mut sender, &rtp(1, 10, &[0; 32]));
        let b = protect(&mut sender, &rtp(1, 11, &[0; 32]));
        // The same payload and sequence number, from two sources, under different key streams.
        assert_ne!(a[28..60], b[28..60]);
        assert!(unprotect(&mut receiver, &a).is_ok());
        assert!(unprotect(&mut receiver, &b).is_ok());
    }
}

#[test]
fn sources_are_limited() {
    let (mut sender, mut receiver) = pair(Profile::AeadAes128Gcm, 3);
    for ssrc in 0..MAX_STREAMS as u32 {
        let protected = protect(&mut sender, &rtp(0, ssrc, b"x"));
        unprotect(&mut receiver, &protected).expect("accepted");
        let protected = protect_rtcp(&mut sender, &rtcp(ssrc, b"r"));
        unprotect_rtcp(&mut receiver, &protected).expect("accepted");
    }
    let mut out = Vec::new();
    let new = MAX_STREAMS as u32;
    assert_eq!(
        sender.protect_rtp(&rtp(0, new, b"x"), &mut out),
        Err(Error::TooManyStreams)
    );
    assert_eq!(
        sender.protect_rtcp(&rtcp(new, b"r"), &mut out),
        Err(Error::TooManyStreams)
    );
    // Sources it has carry on.
    let protected = protect(&mut sender, &rtp(1, 5, b"x"));
    unprotect(&mut receiver, &protected).expect("accepted");

    // A receiver refuses a new source too, even with a valid packet.
    let (mut other_sender, _) = pair(Profile::AeadAes128Gcm, 3);
    let protected = protect(&mut other_sender, &rtp(0, new, b"x"));
    assert_eq!(
        unprotect(&mut receiver, &protected),
        Err(Error::TooManyStreams)
    );
    let protected = protect_rtcp(&mut other_sender, &rtcp(new, b"r"));
    assert_eq!(
        unprotect_rtcp(&mut receiver, &protected),
        Err(Error::TooManyStreams)
    );
    assert!(out.is_empty());
}

#[test]
fn malformed_packets_are_refused() {
    for (seed, profile) in Profile::ALL.into_iter().enumerate() {
        let (mut sender, mut receiver) = pair(profile, seed as u64);
        let mut out = vec![9];
        let packet = rtp(1, 1, b"payload");
        let mut version_1 = packet.clone();
        version_1[0] = 0x40 | (version_1[0] & 0x3f);
        let mut too_many_sources = packet.clone();
        too_many_sources[0] |= 0x0f;
        let mut extension_too_long = packet.clone();
        extension_too_long[12 + 8 + 3] = 0xff;
        let header_alone = &packet[..12];
        let header = rtp(1, 1, &[]).len();
        let over = rtp(1, 1, &vec![0; MAX_PACKET - header + 1]);
        for bad in [
            &packet[..11],
            &version_1,
            &too_many_sources,
            &extension_too_long,
            &over,
        ] {
            assert_eq!(sender.protect_rtp(bad, &mut out), Err(Error::Malformed));
            assert_eq!(receiver.unprotect_rtp(bad, &mut out), Err(Error::Malformed));
        }
        // One that its tag would take over the most a datagram holds.
        let too_long = rtp(
            1,
            1,
            &vec![0; MAX_PACKET - header - profile.rtp_overhead() + 1],
        );
        assert_eq!(
            sender.protect_rtp(&too_long, &mut out),
            Err(Error::Malformed)
        );
        // A header and less than a tag after it.
        assert_eq!(
            receiver.unprotect_rtp(header_alone, &mut out),
            Err(Error::Malformed)
        );
        let longest = rtp(1, 1, &vec![0; MAX_PACKET - header - profile.rtp_overhead()]);
        assert_eq!(protect(&mut sender, &longest).len(), MAX_PACKET);

        let report = rtcp(1, b"report");
        assert_eq!(
            sender.protect_rtcp(&report[..7], &mut out),
            Err(Error::Malformed)
        );
        assert_eq!(
            receiver.unprotect_rtcp(&report, &mut out),
            Err(Error::Malformed)
        );
        // One byte short of the first header, the flag and index, and the tag.
        let protected = protect_rtcp(&mut sender, &rtcp(1, b""));
        let short = &protected[..8 + profile.rtcp_overhead() - 1];
        assert_eq!(
            receiver.unprotect_rtcp(short, &mut out),
            Err(Error::Malformed)
        );
        assert_eq!(unprotect_rtcp(&mut receiver, &protected), Ok(rtcp(1, b"")));
        // Sent unencrypted, with the E flag clear: refused before its tag is looked at.
        let mut clear = protect_rtcp(&mut sender, &report);
        let at = match profile {
            Profile::Aes128CmHmacSha1_80 => clear.len() - 14,
            Profile::AeadAes128Gcm | Profile::AeadAes256Gcm => clear.len() - 4,
        };
        clear[at] &= 0x7f;
        assert_eq!(
            receiver.unprotect_rtcp(&clear, &mut out),
            Err(Error::Malformed)
        );
        assert_eq!(out, [9]);
    }
}

#[test]
fn keys_must_be_the_profiles_lengths() {
    for profile in Profile::ALL {
        let (key, salt) = master(profile, 1);
        assert!(Outbound::new(profile, &key, &salt).is_ok());
        assert_eq!(
            Outbound::new(profile, &key[1..], &salt).err(),
            Some(Error::KeyLength)
        );
        assert_eq!(
            Inbound::new(profile, &key, &salt[1..]).err(),
            Some(Error::KeyLength)
        );
        let longer: Vec<u8> = salt.iter().copied().chain([0]).collect();
        assert_eq!(
            Inbound::new(profile, &key, &longer).err(),
            Some(Error::KeyLength)
        );
    }
}

#[test]
fn profiles_have_dtls_srtps_numbers() {
    assert_eq!(Profile::from_id(0x0001), Some(Profile::Aes128CmHmacSha1_80));
    assert_eq!(Profile::from_id(0x0007), Some(Profile::AeadAes128Gcm));
    assert_eq!(Profile::from_id(0x0008), Some(Profile::AeadAes256Gcm));
    // Only these three: not the 32-bit tags, the null ciphers, PERC's double encryption or ARIA.
    for id in [
        0x0000, 0x0002, 0x0005, 0x0006, 0x0009, 0x000a, 0x000b, 0x000f, 0x0010,
    ] {
        assert_eq!(Profile::from_id(id), None);
    }
    for profile in Profile::ALL {
        assert_eq!(Profile::from_id(profile.id()), Some(profile));
    }
}

#[test]
fn output_goes_after_what_out_holds() {
    let (mut sender, mut receiver) = pair(Profile::Aes128CmHmacSha1_80, 2);
    let packet = rtp(1, 1, b"payload");
    let mut out = b"before".to_vec();
    sender.protect_rtp(&packet, &mut out).expect("protected");
    assert_eq!(out[..6], *b"before");
    let mut opened = b"held".to_vec();
    receiver
        .unprotect_rtp(&out[6..], &mut opened)
        .expect("opened");
    assert_eq!(opened[..4], *b"held");
    assert_eq!(opened[4..], packet[..]);
}

#[test]
fn the_window_slides() {
    let mut window = Window::new(1000);
    assert_eq!(window.check(1000), Err(Error::Replayed));
    assert_eq!(window.check(1001), Ok(()));
    window.record(1003);
    assert_eq!(window.check(1001), Ok(()));
    assert_eq!(window.check(1000), Err(Error::Replayed));
    window.record(1001);
    assert_eq!(window.check(1001), Err(Error::Replayed));
    assert_eq!(window.check(1002), Ok(()));
    // A jump past the whole window forgets it.
    window.record(1003 + WINDOW);
    assert_eq!(window.check(1003 + 1), Ok(()));
    assert_eq!(window.check(1003), Err(Error::Replayed));
    // Indices are reckoned by the shortest way round the sequence numbers.
    let window = Window::new(5 << 16 | 0xfff0);
    assert_eq!(window.estimate(0x0010), Ok(6 << 16 | 0x0010));
    assert_eq!(window.estimate(0xff00), Ok(5 << 16 | 0xff00));
    let window = Window::new(5 << 16 | 0x0010);
    assert_eq!(window.estimate(0xfff0), Ok(4 << 16 | 0xfff0));
    // Exactly half a round away, as RFC 3711's Appendix A takes it: ahead from the lower half
    // of a round, behind from the upper.
    assert_eq!(window.estimate(0x8010), Ok(5 << 16 | 0x8010));
    let window = Window::new(5 << 16 | 0x9000);
    assert_eq!(window.estimate(0x1000), Ok(5 << 16 | 0x1000));
    assert_eq!(Window::new(3).estimate(0xfff0), Err(Error::Replayed));
}

#[test]
fn contexts_go_to_other_threads() {
    fn send<T: Send + Sync>() {}
    send::<Outbound>();
    send::<Inbound>();
}

/// The cost of a voice packet each way: run with `--release -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn cost() {
    for profile in Profile::ALL {
        let (mut sender, mut receiver) = pair(profile, 1);
        let mut times = Vec::new();
        let mut protected = Vec::new();
        let mut opened = Vec::new();
        for i in 0..20_000_u16 {
            let packet = rtp(i, 1, &[0x5a; 160]);
            let start = std::time::Instant::now();
            protected.clear();
            sender
                .protect_rtp(&packet, &mut protected)
                .expect("protected");
            let sent = start.elapsed();
            opened.clear();
            receiver
                .unprotect_rtp(&protected, &mut opened)
                .expect("opened");
            times.push((sent, start.elapsed() - sent));
        }
        let median = |mut values: Vec<std::time::Duration>| {
            values.sort();
            values[values.len() / 2]
        };
        eprintln!(
            "{profile:?}: protect {:?}, unprotect {:?} (medians)",
            median(times.iter().map(|t| t.0).collect()),
            median(times.iter().map(|t| t.1).collect()),
        );
    }
}
