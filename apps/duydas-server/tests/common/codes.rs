//! What an authenticator app does, for the tests.

use duydas_postgres::Connection;
use duydas_sys::crypto::HmacSha1;

/// The code that an app with this secret shows so many steps of 30 seconds from now, by the clock
/// of the database.
pub(crate) fn code(connection: &mut Connection, secret: &str, steps: i64) -> String {
    let mut bits = String::new();
    for letter in secret.bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'2'..=b'7' => letter - b'2' + 26,
            _ => panic!("not base32: {secret}"),
        };
        bits += &format!("{value:05b}");
    }
    let (bytes, _) = bits.as_bytes().as_chunks::<8>();
    let byte = |bits: &[u8; 8]| u8::from_str_radix(str::from_utf8(bits).expect("bits"), 2);
    let key: Vec<u8> = bytes
        .iter()
        .map(|bits| byte(bits).expect("a byte"))
        .collect();
    assert_eq!(key.len(), 20);
    let sql = "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint";
    let seconds: i64 = connection
        .query_optional(sql, &[], |row| row.get(0))
        .expect("read")
        .expect("a time");
    let counter = (seconds / 30 + steps).to_be_bytes();
    let tag = HmacSha1::new(&key).and_then(|key| key.tag(&[&counter]));
    let tag = tag.expect("a tag");
    let at = usize::from(tag[19] % 16);
    let number = u32::from_be_bytes(tag[at..at + 4].try_into().expect("four")) % (1 << 31);
    format!("{:06}", number % 1_000_000)
}
