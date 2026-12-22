//! TLS configurations and sessions give their keys back to the library when dropped, whether the
//! handshake was done, failed or never finished. In a test binary of its own, so that no other
//! test holds keys while this one counts them.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use duydas_sys::crypto::issue::{Request, issue};
use duydas_sys::crypto::keys_in_use;
use duydas_sys::crypto::tls::{ClientConfig, ServerConfig, State, Tls};

#[test]
fn configurations_and_sessions_give_their_keys_back() {
    let count = || keys_in_use().expect("the count");
    let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let before = count();
    let own = issue(&Request::default(), None).expect("a certificate");
    let above = issue(&Request::default(), Some(&own)).expect("another");
    drop(above);
    assert_eq!(count(), before, "issued keys are not kept");
    let server = ServerConfig::new(own.certificate.as_bytes(), own.key.as_bytes());
    let server = Arc::new(server.expect("an identity"));
    let client = ClientConfig::new(own.certificate.as_bytes()).expect("an authority");
    let client = Arc::new(client);
    let held = count();

    // To the end, with a certificate that is refused, and given up after each message.
    for (host, flights) in [
        ("localhost", 3),
        ("another", 3),
        ("localhost", 1),
        ("localhost", 2),
    ] {
        let mut ends = [
            Tls::client(&client, host, now).expect("a client"),
            Tls::server(&server).expect("a server"),
        ];
        let (mut data, mut input) = (Vec::new(), Vec::new());
        for flight in 0..=flights {
            let mut out = Vec::new();
            ends[flight % 2].receive(&input, &mut data, &mut out);
            input = out;
        }
        if flights == 3 {
            let connected = ends.iter().all(|end| end.state() == State::Connected);
            assert_eq!(connected, host == "localhost");
        }
        assert!(count() > held || host == "another");
        drop(ends);
        assert_eq!(count(), held, "{host}, {flights}");
    }
    drop((server, client));
    assert_eq!(count(), before);
}
