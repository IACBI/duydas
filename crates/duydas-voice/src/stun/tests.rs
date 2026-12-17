use super::*;
use crate::testing::Rng;

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    assert!(digits.len().is_multiple_of(2), "whole bytes");
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).expect("ascii"), 16).expect("hex"))
        .collect()
}

/// RFC 5769's short-term password, for all three of its ICE messages.
const PASSWORD: &str = "VOkJxbRl1RmTxUk/WvJxBt";
const TRANSACTION: &str = "b7e7a701 bc34d686 fa87dfae";

fn key(password: &str) -> HmacSha1 {
    HmacSha1::new(password.as_bytes()).expect("a key")
}

fn transaction() -> [u8; 12] {
    hex(TRANSACTION).try_into().expect("12 bytes")
}

/// Reads and verifies a message under [`PASSWORD`].
fn read(data: &[u8]) -> Verified<'_> {
    Message::parse(data)
        .expect("a message")
        .verify(&key(PASSWORD))
        .expect("verified")
}

/// RFC 5769 §2.1: a Binding request with ICE's attributes. Its padding is spaces.
fn sample_request() -> Vec<u8> {
    hex("00010058 2112a442 b7e7a701 bc34d686 fa87dfae
         80220010 5354554e 20746573 7420636c 69656e74
         00240004 6e0001ff
         80290008 932ff9b1 51263b36
         00060009 6576746a 3a683676 59202020
         00080014 9aeaa70c bfd8cb56 781ef2b5 b2d3f249 c1b571a2
         80280004 e57a3bcf")
}

/// RFC 5769 §2.2: its success response, to 192.0.2.1 port 32853.
fn sample_ipv4_response() -> Vec<u8> {
    hex("0101003c 2112a442 b7e7a701 bc34d686 fa87dfae
         8022000b 74657374 20766563 746f7220
         00200008 0001a147 e112a643
         00080014 2b91f599 fd9e90c3 8c7489f9 2af9ba53 f06be7d7
         80280004 c07d4c96")
}

/// RFC 5769 §2.3: the same, to [2001:db8:1234:5678:11:2233:4455:6677] port 32853.
fn sample_ipv6_response() -> Vec<u8> {
    hex("01010048 2112a442 b7e7a701 bc34d686 fa87dfae
         8022000b 74657374 20766563 746f7220
         00200014 0002a147 0113a9fa a5d3f179 bc25f4b5 bed2b9d9
         00080014 a382954e 4be67bf1 1784c97c 8292c275 bfe3ed41
         80280004 c8fb0b4c")
}

/// RFC 5769 §2.4: a request with long-term credentials, NONCE and REALM, and no FINGERPRINT.
fn sample_long_term_request() -> Vec<u8> {
    hex("00010060 2112a442 78ad3433 c6ad72c0 29da412e
         00060012 e3839ee3 8388e383 aae38383 e382afe3 82b90000
         0015001c 662f2f34 39396b39 35346436 4f4c3334 6f4c3946 53547679 36347341
         0014000b 6578616d 706c652e 6f726700
         00080014 f6702465 6dd64a3e 02b8e071 2e85c9a2 8ca89666")
}

#[test]
fn crc32_is_v42s() {
    // The check value every CRC-32 of this kind gives (RFC 1952's, and zlib's).
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
}

#[test]
fn rfc_5769s_request_is_read_and_verified() {
    let data = sample_request();
    let message = Message::parse(&data).expect("a message");
    assert_eq!(message.class(), Class::Request);
    assert_eq!(message.method(), BINDING);
    assert_eq!(message.transaction(), transaction());
    assert_eq!(message.username(), Some("evtj:h6vY"));
    assert!(message.fingerprinted());
    assert!(message.has_integrity());
    let verified = message.verify(&key(PASSWORD)).expect("verified");
    assert_eq!(verified.class(), Class::Request);
    assert_eq!(verified.method(), BINDING);
    assert_eq!(verified.transaction(), transaction());
    assert_eq!(verified.software(), Some("STUN test client"));
    assert_eq!(verified.priority(), Some(0x6e00_01ff));
    assert_eq!(verified.ice_controlled(), Some(0x932f_f9b1_5126_3b36));
    assert_eq!(verified.ice_controlling(), None);
    assert!(!verified.use_candidate());
    assert_eq!(verified.username(), Some("evtj:h6vY"));
    assert!(verified.unknown_required().is_empty());
    assert_eq!(
        message.verify(&key("VOkJxbRl1RmTxUk/WvJxBu")).err(),
        Some(Error::Integrity)
    );
}

#[test]
fn rfc_5769s_responses_are_read_and_verified() {
    let v4: SocketAddr = "192.0.2.1:32853".parse().expect("an address");
    let v6: SocketAddr = "[2001:db8:1234:5678:11:2233:4455:6677]:32853"
        .parse()
        .expect("an address");
    for (data, address) in [(sample_ipv4_response(), v4), (sample_ipv6_response(), v6)] {
        let message = Message::parse(&data).expect("a message");
        assert_eq!(message.class(), Class::Success);
        assert_eq!(message.username(), None);
        let verified = message.verify(&key(PASSWORD)).expect("verified");
        assert_eq!(verified.class(), Class::Success);
        assert_eq!(verified.method(), BINDING);
        assert_eq!(verified.transaction(), transaction());
        assert_eq!(verified.software(), Some("test vector"));
        assert_eq!(verified.xor_mapped_address(), Some(address));
        assert_eq!(
            message.verify(&key("password")).err(),
            Some(Error::Integrity)
        );
    }
}

#[test]
fn rfc_5769s_long_term_request_is_read_but_not_verified() {
    let data = sample_long_term_request();
    let message = Message::parse(&data).expect("a message");
    assert_eq!(message.username(), Some("マトリックス"));
    assert!(!message.fingerprinted());
    assert!(message.has_integrity());
    // Without FINGERPRINT, ICE takes nothing, whatever the key.
    assert_eq!(
        message.verify(&key(PASSWORD)).err(),
        Some(Error::Fingerprint)
    );
}

/// Replaces the padding of `data`'s attributes with zeros, as a writer must send it.
fn zero_padding(data: &mut [u8]) {
    let mut at = HEADER;
    while at < data.len() {
        let length = usize::from(u16::from_be_bytes([data[at + 2], data[at + 3]]));
        let next = at + 4 + length.next_multiple_of(4);
        data[at + 4 + length..next].fill(0);
        at = next;
    }
}

/// Where the first attribute of `kind` starts in `data`.
fn attribute_at(data: &[u8], kind: u16) -> usize {
    let mut at = HEADER;
    loop {
        if u16::from_be_bytes([data[at], data[at + 1]]) == kind {
            return at;
        }
        let length = usize::from(u16::from_be_bytes([data[at + 2], data[at + 3]]));
        at += 4 + length.next_multiple_of(4);
    }
}

#[test]
fn the_writer_gives_rfc_5769s_messages_with_zeros_for_padding() {
    // RFC 5769 pads with spaces, which a writer must not (RFC 8489 §14): everything before
    // MESSAGE-INTEGRITY is the same but for the padding, and the rest verifies.
    let mut request = Writer::new(Class::Request, BINDING, transaction()).expect("a writer");
    request.software("STUN test client").expect("fits");
    request.priority(0x6e00_01ff).expect("fits");
    request.ice_controlled(0x932f_f9b1_5126_3b36).expect("fits");
    request.username("evtj:h6vY").expect("fits");
    let request = request.finish(Some(&key(PASSWORD))).expect("a message");

    let mut ipv4 = Writer::new(Class::Success, BINDING, transaction()).expect("a writer");
    ipv4.software("test vector").expect("fits");
    ipv4.xor_mapped_address("192.0.2.1:32853".parse().expect("an address"))
        .expect("fits");
    let ipv4 = ipv4.finish(Some(&key(PASSWORD))).expect("a message");

    let mut ipv6 = Writer::new(Class::Success, BINDING, transaction()).expect("a writer");
    ipv6.software("test vector").expect("fits");
    ipv6.xor_mapped_address(
        "[2001:db8:1234:5678:11:2233:4455:6677]:32853"
            .parse()
            .expect("an address"),
    )
    .expect("fits");
    let ipv6 = ipv6.finish(Some(&key(PASSWORD))).expect("a message");

    for (written, mut sample) in [
        (request, sample_request()),
        (ipv4, sample_ipv4_response()),
        (ipv6, sample_ipv6_response()),
    ] {
        zero_padding(&mut sample);
        assert_eq!(written.len(), sample.len());
        let at = attribute_at(&sample, attribute::MESSAGE_INTEGRITY);
        assert_eq!(written[..at], sample[..at]);
        read(&written);
    }
}

#[test]
fn the_writer_tags_as_rfc_8489_says() {
    // MESSAGE-INTEGRITY computed here by hand, from RFC 8489 §14.5's words: over the message up
    // to it, the header's length counting up to its end; and FINGERPRINT over all before it.
    let mut writer = Writer::new(Class::Request, BINDING, transaction()).expect("a writer");
    writer.username("abc:def").expect("fits");
    writer.use_candidate().expect("fits");
    let written = writer.finish(Some(&key(PASSWORD))).expect("a message");
    let at = attribute_at(&written, attribute::MESSAGE_INTEGRITY);
    let mut header = written[..HEADER].to_vec();
    header[2..4].copy_from_slice(&((at + 24 - HEADER) as u16).to_be_bytes());
    let tag = key(PASSWORD)
        .tag(&[&header, &written[HEADER..at]])
        .expect("a tag");
    assert_eq!(written[at..at + 4], [0x00, 0x08, 0x00, 0x14]);
    assert_eq!(written[at + 4..at + 24], tag);
    let end = written.len();
    assert_eq!(written[end - 8..end - 4], [0x80, 0x28, 0x00, 0x04]);
    let crc = crc32(&written[..end - 8]) ^ 0x5354_554E;
    assert_eq!(written[end - 4..], crc.to_be_bytes());
    assert_eq!(
        usize::from(u16::from_be_bytes([written[2], written[3]])),
        end - HEADER
    );
}

#[test]
fn no_changed_bit_gets_through() {
    let key = key(PASSWORD);
    for data in [
        sample_request(),
        sample_ipv4_response(),
        sample_ipv6_response(),
    ] {
        for bit in 0..data.len() * 8 {
            let mut changed = data.clone();
            changed[bit / 8] ^= 1 << (bit % 8);
            let read = Message::parse(&changed).and_then(|message| message.verify(&key));
            assert!(read.is_err(), "bit {bit} got through");
        }
    }
    // A bit flipped in FINGERPRINT's type leaves an attribute after MESSAGE-INTEGRITY, which RFC
    // 8489 has ignored: the message reads, without a fingerprint, and is not verified.
    let mut data = sample_request();
    let end = data.len();
    data[end - 7] ^= 0x01;
    let message = Message::parse(&data).expect("a message");
    assert!(!message.fingerprinted());
    assert_eq!(message.verify(&key).err(), Some(Error::Fingerprint));
}

/// Sets FINGERPRINT, the last attribute of `data`, to match the rest, as anyone can.
fn refingerprint(data: &mut [u8]) {
    let end = data.len();
    let crc = crc32(&data[..end - 8]) ^ 0x5354_554E;
    data[end - 4..].copy_from_slice(&crc.to_be_bytes());
}

#[test]
fn integrity_is_checked_on_its_own() {
    // FINGERPRINT is no defence: anyone can recompute it. Every bit flipped before it, the tag's
    // own included, with the fingerprint made to match again, must fail MESSAGE-INTEGRITY.
    let key = key(PASSWORD);
    for data in [
        sample_request(),
        sample_ipv4_response(),
        sample_ipv6_response(),
    ] {
        let tag = attribute_at(&data, attribute::MESSAGE_INTEGRITY) + 4;
        let mut fingerprinted = 0;
        for bit in 0..(data.len() - 8) * 8 {
            let mut changed = data.clone();
            changed[bit / 8] ^= 1 << (bit % 8);
            refingerprint(&mut changed);
            let Ok(message) = Message::parse(&changed) else {
                continue;
            };
            if !message.fingerprinted() {
                continue;
            }
            fingerprinted += 1;
            assert_eq!(
                message.verify(&key).err(),
                Some(Error::Integrity),
                "bit {bit}"
            );
        }
        // Every bit of the tag, and many before it, made it through to MESSAGE-INTEGRITY.
        assert!(fingerprinted > (tag + 20 - HEADER) * 4, "{fingerprinted}");
    }
}

#[test]
fn a_changed_fingerprint_is_refused_before_anything_else() {
    let mut data = sample_request();
    let end = data.len();
    data[end - 1] ^= 1;
    assert_eq!(Message::parse(&data).err(), Some(Error::Fingerprint));
    // A changed tag is caught by the fingerprint first, as it covers the tag.
    let mut data = sample_request();
    let at = attribute_at(&data, attribute::MESSAGE_INTEGRITY);
    data[at + 10] ^= 1;
    assert_eq!(Message::parse(&data).err(), Some(Error::Fingerprint));
}

/// A request built by hand: `attributes` (type, value) in order, then FINGERPRINT if asked.
/// MESSAGE-INTEGRITY, where `attributes` has it, is computed in place under [`PASSWORD`].
fn by_hand(attributes: &[(u16, &[u8])], fingerprint: bool) -> Vec<u8> {
    let mut data = hex("0001 0000 2112a442");
    data.extend_from_slice(&transaction());
    for &(kind, value) in attributes {
        data.extend_from_slice(&kind.to_be_bytes());
        data.extend_from_slice(&(value.len() as u16).to_be_bytes());
        if kind == attribute::MESSAGE_INTEGRITY {
            let at = data.len() - 4;
            let mut header = data[..HEADER].to_vec();
            header[2..4].copy_from_slice(&((at + 24 - HEADER) as u16).to_be_bytes());
            let tag = key(PASSWORD)
                .tag(&[&header, &data[HEADER..at]])
                .expect("a tag");
            data.extend_from_slice(&tag);
        } else {
            data.extend_from_slice(value);
            data.resize(data.len().next_multiple_of(4), 0);
        }
    }
    let mut length = data.len() - HEADER;
    if fingerprint {
        length += 8;
    }
    data[2..4].copy_from_slice(&(length as u16).to_be_bytes());
    if fingerprint {
        let crc = crc32(&data) ^ 0x5354_554E;
        data.extend_from_slice(&[0x80, 0x28, 0x00, 0x04]);
        data.extend_from_slice(&crc.to_be_bytes());
    }
    data
}

/// A request built by hand with `attributes`, then MESSAGE-INTEGRITY and FINGERPRINT.
fn sealed(attributes: &[(u16, &[u8])]) -> Vec<u8> {
    let mut all = attributes.to_vec();
    all.push((attribute::MESSAGE_INTEGRITY, &[0; 20]));
    by_hand(&all, true)
}

#[test]
fn attributes_after_message_integrity_do_not_count() {
    let data = by_hand(
        &[
            (attribute::USERNAME, b"a:b"),
            (attribute::MESSAGE_INTEGRITY, &[0; 20]),
            (attribute::SOFTWARE, b"after"),
            (attribute::USE_CANDIDATE, &[]),
            // Even one that must be understood, and is not.
            (0x7001, b"x"),
            // Or a second MESSAGE-INTEGRITY, whatever it holds.
            (attribute::MESSAGE_INTEGRITY, &[0; 20]),
        ],
        true,
    );
    let verified = read(&data);
    assert_eq!(verified.username(), Some("a:b"));
    assert_eq!(verified.software(), None);
    assert!(!verified.use_candidate());
    assert!(verified.unknown_required().is_empty());
    assert_eq!(verified.attributes().count(), 1);
}

#[test]
fn the_first_of_an_attribute_counts() {
    let attributes: [(u16, &[u8]); 4] = [
        (attribute::PRIORITY, &[0, 0, 0, 1]),
        (attribute::PRIORITY, &[0, 0, 0, 2]),
        (attribute::USERNAME, b"first"),
        (attribute::USERNAME, b"second"),
    ];
    let data = sealed(&attributes);
    let verified = read(&data);
    assert_eq!(verified.priority(), Some(1));
    assert_eq!(verified.username(), Some("first"));
    assert_eq!(verified.attributes().count(), 4);
    // Without MESSAGE-INTEGRITY, nothing is verified.
    let data = by_hand(&attributes, true);
    let message = Message::parse(&data).expect("a message");
    assert!(!message.has_integrity());
    assert_eq!(message.verify(&key(PASSWORD)).err(), Some(Error::Integrity));
}

#[test]
fn attributes_not_understood_are_told_apart() {
    let data = sealed(&[
        (0x8123, b"optional"),
        (0x0123, b"required"),
        (attribute::USERNAME, b"a:b"),
        (0x7FFF, b""),
        (0x0123, b"again"),
        (0x8000, b""),
        (0xFFFF, b""),
        // RFC 5769's long-term request carries these two, which TURN would need.
        (0x0015, b"nonce"),
        (0x0014, b"realm"),
    ]);
    let verified = read(&data);
    // Each once, in order; those from 0x8000 up may be ignored.
    assert_eq!(
        verified.unknown_required(),
        [0x0123, 0x7FFF, 0x0015, 0x0014]
    );
    let kinds: Vec<u16> = verified.attributes().map(|(kind, _)| kind).collect();
    assert_eq!(
        kinds,
        [
            0x8123,
            0x0123,
            attribute::USERNAME,
            0x7FFF,
            0x0123,
            0x8000,
            0xFFFF,
            0x0015,
            0x0014
        ]
    );
    let values: Vec<&[u8]> = verified.attributes().map(|(_, value)| value).collect();
    assert_eq!(values[0], b"optional");
    assert_eq!(values[2], b"a:b");
    // MAPPED-ADDRESS is understood, though not read.
    let data = sealed(&[(attribute::MAPPED_ADDRESS, &hex("0001 1234 c0000201"))]);
    let verified = read(&data);
    assert!(verified.unknown_required().is_empty());
    assert_eq!(verified.xor_mapped_address(), None);
}

#[test]
fn every_class_and_method_goes_both_ways() {
    for (class, binding) in [
        (Class::Request, 0x0001),
        (Class::Indication, 0x0011),
        (Class::Success, 0x0101),
        (Class::Error, 0x0111),
    ] {
        let data = Writer::new(class, BINDING, transaction())
            .expect("a writer")
            .finish(None)
            .expect("a message");
        assert_eq!(u16::from_be_bytes([data[0], data[1]]), binding, "{class:?}");
        for method in [
            0x000, 0x001, 0x00F, 0x010, 0x07F, 0x080, 0x555, 0xAAA, 0xFFF,
        ] {
            let data = Writer::new(class, method, transaction())
                .expect("a writer")
                .finish(Some(&key(PASSWORD)))
                .expect("a message");
            assert_eq!(data[0] & 0xC0, 0);
            let message = Message::parse(&data).expect("a message");
            assert_eq!((message.class(), message.method()), (class, method));
            let verified = read(&data);
            assert_eq!((verified.class(), verified.method()), (class, method));
        }
    }
    assert!(Writer::new(Class::Request, 0x1000, transaction()).is_err());
}

#[test]
fn addresses_go_both_ways() {
    let mut rng = Rng(5);
    for round in 0..200 {
        let mut id = [0; 12];
        id.iter_mut().for_each(|byte| *byte = rng.next() as u8);
        let port = rng.next() as u16;
        let address = if round % 2 == 0 {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::from(rng.next() as u32)), port)
        } else {
            // Not IPv4-mapped, which goes out as IPv4 (below).
            let ip = u128::from(rng.next() | 1 << 63) << 64 | u128::from(rng.next());
            SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), port)
        };
        let mut writer = Writer::new(Class::Success, BINDING, id).expect("a writer");
        writer.xor_mapped_address(address).expect("fits");
        let data = writer.finish(Some(&key(PASSWORD))).expect("a message");
        let verified = read(&data);
        assert_eq!(verified.xor_mapped_address(), Some(address));
        assert_eq!(verified.transaction(), id);
    }
    // An IPv4 peer as a dual-stack socket reports it goes out as IPv4.
    let mut writer = Writer::new(Class::Success, BINDING, transaction()).expect("a writer");
    writer
        .xor_mapped_address("[::ffff:192.0.2.1]:32853".parse().expect("an address"))
        .expect("fits");
    let data = writer.finish(Some(&key(PASSWORD))).expect("a message");
    let at = attribute_at(&data, attribute::XOR_MAPPED_ADDRESS);
    assert_eq!(data[at + 2..at + 6], [0x00, 0x08, 0x00, 0x01]);
    assert_eq!(
        read(&data).xor_mapped_address(),
        Some("192.0.2.1:32853".parse().expect("an address"))
    );
    // A family other than IPv4 and IPv6 is ignored.
    let data = sealed(&[(attribute::XOR_MAPPED_ADDRESS, &hex("0003 1234 c0000201"))]);
    assert_eq!(read(&data).xor_mapped_address(), None);
}

#[test]
fn errors_go_both_ways() {
    let mut writer = Writer::new(Class::Error, BINDING, transaction()).expect("a writer");
    writer
        .error_code(code::UNKNOWN_ATTRIBUTE, "Unknown Attribute")
        .expect("fits");
    writer
        .unknown_attributes(&[0x0015, 0x0014, 0x7001])
        .expect("fits");
    let data = writer.finish(Some(&key(PASSWORD))).expect("a message");
    let verified = read(&data);
    assert_eq!(verified.class(), Class::Error);
    assert_eq!(verified.error_code(), Some(420));
    assert_eq!(verified.error_reason(), Some("Unknown Attribute"));
    let unknown: Vec<u16> = verified.unknown_attributes().collect();
    assert_eq!(unknown, [0x0015, 0x0014, 0x7001]);
    for code in [300, 399, 400, 487, 500, 699] {
        let mut writer = Writer::new(Class::Error, BINDING, transaction()).expect("a writer");
        writer.error_code(code, "").expect("fits");
        let data = writer.finish(Some(&key(PASSWORD))).expect("a message");
        assert_eq!(read(&data).error_code(), Some(code));
    }
    // The reserved bits are ignored, and a reason that is not UTF-8 costs only the reason.
    let data = sealed(&[(attribute::ERROR_CODE, &[0xFF, 0xFF, 0xFC, 20, 0xC3, 0x28])]);
    let verified = read(&data);
    assert_eq!(verified.error_code(), Some(420));
    assert_eq!(verified.error_reason(), None);

    let mut writer = Writer::new(Class::Error, BINDING, transaction()).expect("a writer");
    assert_eq!(writer.error_code(299, ""), Err(Error::Invalid));
    assert_eq!(writer.error_code(700, ""), Err(Error::Invalid));
    assert_eq!(
        writer.error_code(400, &"é".repeat(128)),
        Err(Error::Invalid)
    );
    assert_eq!(writer.error_code(400, &"é".repeat(127)), Ok(()));
}

#[test]
fn ice_attributes_go_both_ways() {
    let mut writer = Writer::new(Class::Request, BINDING, transaction()).expect("a writer");
    writer.username("RFRAG:LFRAG").expect("fits");
    writer.priority(0x7E7F_00FF).expect("fits");
    writer.ice_controlling(u64::MAX - 1).expect("fits");
    writer.use_candidate().expect("fits");
    let data = writer.finish(Some(&key(PASSWORD))).expect("a message");
    let verified = read(&data);
    assert_eq!(verified.username(), Some("RFRAG:LFRAG"));
    assert_eq!(verified.priority(), Some(0x7E7F_00FF));
    assert_eq!(verified.ice_controlling(), Some(u64::MAX - 1));
    assert_eq!(verified.ice_controlled(), None);
    assert!(verified.use_candidate());
}

#[test]
fn software_not_utf8_costs_only_itself() {
    let data = sealed(&[
        (attribute::SOFTWARE, &[0xC3, 0x28]),
        (attribute::PRIORITY, &[0, 0, 0, 7]),
    ]);
    let verified = read(&data);
    assert_eq!(verified.software(), None);
    assert_eq!(verified.priority(), Some(7));
}

#[test]
fn padding_is_written_as_zeros() {
    for length in 0..9 {
        let mut writer = Writer::new(Class::Indication, BINDING, transaction()).expect("a writer");
        writer.attribute(0x8100, &vec![0xFF; length]).expect("fits");
        let data = writer.finish(None).expect("a message");
        let padded = length.next_multiple_of(4);
        assert_eq!(data.len(), HEADER + 4 + padded + 8);
        assert!(
            data[HEADER + 4 + length..HEADER + 4 + padded]
                .iter()
                .all(|&byte| byte == 0)
        );
    }
}

#[test]
fn the_writer_refuses_what_a_message_cannot_hold() {
    let mut writer = Writer::new(Class::Request, BINDING, transaction()).expect("a writer");
    assert_eq!(writer.username(&"a".repeat(509)), Err(Error::Invalid));
    assert_eq!(writer.username(&"a".repeat(508)), Ok(()));
    // Bytes, not characters: 254 of "ş" are 508 bytes, and 255 are too many.
    assert_eq!(writer.username(&"ş".repeat(255)), Err(Error::Invalid));
    assert_eq!(writer.username(&"ş".repeat(254)), Ok(()));
    assert_eq!(writer.software(&"ş".repeat(128)), Err(Error::Invalid));
    assert_eq!(writer.software(&"ş".repeat(127)), Ok(()));
    // The types this module knows go through their own methods, which keep them in form.
    for kind in attribute::KNOWN {
        assert_eq!(
            writer.attribute(kind, &[0; 3]),
            Err(Error::Invalid),
            "{kind:#06x}"
        );
    }
    assert_eq!(
        writer.attribute(0x8100, &vec![0; 65_536]),
        Err(Error::Invalid)
    );

    // Filled to the most it holds: what finish adds still fits the header's length.
    let mut writer = Writer::new(Class::Request, BINDING, transaction()).expect("a writer");
    let room = MAX_BODY - TRAILER - 4;
    assert_eq!(
        writer.attribute(0x8100, &vec![0; room + 1]),
        Err(Error::Invalid)
    );
    writer.attribute(0x8100, &vec![0; room]).expect("fits");
    assert_eq!(writer.priority(1), Err(Error::Invalid));
    let data = writer.finish(Some(&key(PASSWORD))).expect("a message");
    assert_eq!(data.len(), HEADER + MAX_BODY);
    read(&data);
}

#[test]
fn malformed_messages_are_refused() {
    let good = sample_request();
    assert!(Message::parse(&good).is_ok());
    // A length that is not whole words, with the bytes to match it: the walk over attributes
    // relies on its refusal, or it would index past the end.
    let mut ragged = hex("0001 0002 2112a442");
    ragged.extend_from_slice(&transaction());
    ragged.extend_from_slice(&[0x80, 0x22]);
    let cases: [(&str, Vec<u8>); 8] = [
        ("empty", Vec::new()),
        ("shorter than the header", good[..19].to_vec()),
        ("the first bit set", {
            let mut data = good.clone();
            data[0] |= 0x80;
            data
        }),
        ("the second bit set", {
            let mut data = good.clone();
            data[0] |= 0x40;
            data
        }),
        ("another cookie", {
            let mut data = good.clone();
            data[7] ^= 1;
            data
        }),
        ("a length not in words", {
            let mut data = good.clone();
            data[3] += 1;
            data
        }),
        ("a length not in words, matching the bytes", ragged),
        ("a length not the rest", good[..good.len() - 4].to_vec()),
    ];
    for (name, data) in cases {
        assert_eq!(Message::parse(&data).err(), Some(Error::NotStun), "{name}");
    }

    let attribute_cases: [(&str, Vec<u8>); 15] = [
        ("an attribute past the end", {
            let mut data = by_hand(&[(attribute::SOFTWARE, b"abcd")], false);
            data[HEADER + 3] = 5;
            data
        }),
        ("an attribute after FINGERPRINT", {
            // The fingerprint matches, counting the attribute after it in the header's length.
            let mut data = by_hand(&[(attribute::USERNAME, b"a:b")], false);
            let at = data.len();
            data.extend_from_slice(&[0x80, 0x28, 0x00, 0x04, 0, 0, 0, 0]);
            data.extend_from_slice(&[0x80, 0x22, 0x00, 0x00]);
            let length = (data.len() - HEADER) as u16;
            data[2..4].copy_from_slice(&length.to_be_bytes());
            let crc = crc32(&data[..at]) ^ 0x5354_554E;
            data[at + 4..at + 8].copy_from_slice(&crc.to_be_bytes());
            data
        }),
        (
            "FINGERPRINT of 8 bytes",
            by_hand(&[(attribute::FINGERPRINT, &[0; 8])], false),
        ),
        ("MESSAGE-INTEGRITY of 16 bytes", {
            let mut data = by_hand(&[(attribute::USERNAME, b"a")], false);
            data.extend_from_slice(&[0x00, 0x08, 0x00, 0x10]);
            data.extend_from_slice(&[0; 16]);
            data
        }),
        (
            "PRIORITY of 3 bytes",
            by_hand(&[(attribute::PRIORITY, &[0; 3])], true),
        ),
        (
            "PRIORITY of 8 bytes",
            by_hand(&[(attribute::PRIORITY, &[0; 8])], true),
        ),
        (
            "USE-CANDIDATE with a value",
            by_hand(&[(attribute::USE_CANDIDATE, &[0; 4])], true),
        ),
        (
            "ICE-CONTROLLING of 4 bytes",
            by_hand(&[(attribute::ICE_CONTROLLING, &[0; 4])], true),
        ),
        (
            "ICE-CONTROLLED of 12 bytes",
            by_hand(&[(attribute::ICE_CONTROLLED, &[0; 12])], true),
        ),
        (
            "an IPv4 address of 20 bytes",
            by_hand(
                &[(
                    attribute::XOR_MAPPED_ADDRESS,
                    &hex("0001 1234 00000000 00000000 00000000 00000000"),
                )],
                true,
            ),
        ),
        (
            "an IPv6 address of 8 bytes",
            by_hand(
                &[(attribute::MAPPED_ADDRESS, &hex("0002 1234 00000000"))],
                true,
            ),
        ),
        (
            "an address of 3 bytes",
            by_hand(&[(attribute::XOR_MAPPED_ADDRESS, &[0, 3, 0])], true),
        ),
        (
            "error class 7",
            by_hand(&[(attribute::ERROR_CODE, &[0, 0, 7, 0])], true),
        ),
        (
            "error number 100",
            by_hand(&[(attribute::ERROR_CODE, &[0, 0, 4, 100])], true),
        ),
        (
            "a username not UTF-8",
            by_hand(&[(attribute::USERNAME, &[0xC3, 0x28])], true),
        ),
    ];
    for (name, mut data) in attribute_cases {
        // Those built without a fingerprint get the header's length set to their bytes; the
        // others have it right, so that their fingerprints match and the attribute is what fails.
        let length = (data.len() - HEADER) as u16;
        data[2..4].copy_from_slice(&length.to_be_bytes());
        assert_eq!(
            Message::parse(&data).err(),
            Some(Error::Attribute),
            "{name}"
        );
    }
    // The same values with nothing wrong are taken.
    for data in [
        by_hand(&[(attribute::ERROR_CODE, &[0, 0, 6, 99])], true),
        by_hand(&[(attribute::UNKNOWN_ATTRIBUTES, &[0, 1])], true),
        by_hand(&[(attribute::USERNAME, "ş:ğ".as_bytes())], true),
    ] {
        assert!(Message::parse(&data).is_ok());
    }
    let data = by_hand(&[(attribute::UNKNOWN_ATTRIBUTES, &[0, 1, 2])], true);
    assert_eq!(Message::parse(&data).err(), Some(Error::Attribute));
}

#[test]
fn bytes_changed_at_random_never_panic() {
    let key = key(PASSWORD);
    let mut rng = Rng(11);
    let samples = [
        sample_request(),
        sample_ipv4_response(),
        sample_ipv6_response(),
        sample_long_term_request(),
    ];
    for round in 0..20_000 {
        let data = rng.mutate(&samples[round % samples.len()]);
        let Ok(message) = Message::parse(&data) else {
            continue;
        };
        let _ = (
            message.username(),
            message.transaction(),
            format!("{message:?}"),
        );
        if let Ok(verified) = message.verify(&key) {
            // Only the samples themselves get through: a change is always caught.
            assert!(samples.contains(&data), "round {round}");
            let _ = (
                verified.username(),
                verified.software(),
                verified.xor_mapped_address(),
                verified.priority(),
                verified.ice_controlling(),
                verified.ice_controlled(),
                verified.error_code(),
                verified.error_reason(),
                verified.unknown_attributes().count(),
                verified.unknown_required(),
                verified.attributes().count(),
            );
        }
    }
}

#[test]
fn transactions_are_random() {
    let ids: Vec<[u8; 12]> = (0..64).map(|_| new_transaction().expect("an id")).collect();
    for (i, a) in ids.iter().enumerate() {
        for b in &ids[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

#[test]
fn errors_say_what_happened() {
    assert_eq!(Error::from(crypto::Error::BadTag), Error::Integrity);
    for error in [
        Error::NotStun,
        Error::Attribute,
        Error::Fingerprint,
        Error::Integrity,
        Error::Invalid,
    ] {
        assert!(!error.to_string().is_empty());
    }
}

#[test]
#[ignore = "a measurement"]
fn cost() {
    // A connectivity check as ICE sends one, and its answer.
    let key = key(PASSWORD);
    let mut times = Vec::new();
    for round in 0..20_000_u32 {
        let start = std::time::Instant::now();
        let mut writer = Writer::new(Class::Request, BINDING, transaction()).expect("a writer");
        writer.username("abcd1234:efgh5678").expect("fits");
        writer.priority(0x6E00_01FF).expect("fits");
        writer.ice_controlling(u64::from(round)).expect("fits");
        writer.use_candidate().expect("fits");
        let request = writer.finish(Some(&key)).expect("a message");
        let written = start.elapsed();
        let check = Message::parse(&request)
            .and_then(|message| message.verify(&key))
            .expect("a check");
        let mut writer =
            Writer::new(Class::Success, BINDING, check.transaction()).expect("a writer");
        writer
            .xor_mapped_address("192.0.2.1:32853".parse().expect("an address"))
            .expect("fits");
        let response = writer.finish(Some(&key)).expect("a message");
        let answered = start.elapsed();
        Message::parse(&response)
            .and_then(|message| message.verify(&key))
            .expect("an answer");
        times.push((written, answered - written, start.elapsed() - answered));
    }
    let median = |mut values: Vec<std::time::Duration>| {
        values.sort();
        values[values.len() / 2]
    };
    eprintln!(
        "write a check {:?}, read it and answer {:?}, read the answer {:?} (medians)",
        median(times.iter().map(|t| t.0).collect()),
        median(times.iter().map(|t| t.1).collect()),
        median(times.iter().map(|t| t.2).collect()),
    );
}
