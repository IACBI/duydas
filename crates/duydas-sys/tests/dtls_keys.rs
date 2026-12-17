//! Certificates and DTLS sessions give their keys back to the library when dropped, whether the
//! handshake was done, failed or never finished. In a test binary of its own, so that no other
//! test holds keys while this one counts them.

use std::sync::Arc;

use duydas_sys::crypto::dtls::{Certificate, Dtls, Role, State};
use duydas_sys::crypto::keys_in_use;

/// Hands every datagram across at once, with time going on, until neither side has anything
/// more to send nor waits for anything.
fn run(client: &mut Dtls, server: &mut Dtls) {
    let mut now = 0;
    for _ in 0..1_000 {
        let mut moved = false;
        while let Some(datagram) = client.poll_transmit() {
            server.receive(now, &datagram);
            moved = true;
        }
        while let Some(datagram) = server.poll_transmit() {
            client.receive(now, &datagram);
            moved = true;
        }
        if !moved {
            let Some(next) = [client.deadline(), server.deadline()]
                .into_iter()
                .flatten()
                .min()
            else {
                return;
            };
            now = next;
            client.handle_timeout(now);
            server.handle_timeout(now);
        }
    }
    panic!("the sessions never settled");
}

#[test]
fn certificates_and_sessions_give_their_keys_back() {
    let count = || keys_in_use().expect("the count");
    let before = count();
    let (ours, theirs) = (
        Arc::new(Certificate::generate().expect("a certificate")),
        Arc::new(Certificate::generate().expect("a certificate")),
    );
    assert_eq!(count(), before + 2, "a key pair each");
    for expected in [theirs.fingerprint(), [0; 32]] {
        let mut client = Dtls::new(Role::Client, ours.clone(), &expected, 0).expect("a client");
        let mut server =
            Dtls::new(Role::Server, theirs.clone(), &ours.fingerprint(), 0).expect("a server");
        run(&mut client, &mut server);
        if expected == [0; 32] {
            assert!(matches!(client.state(), State::Failed(_)));
        } else {
            assert_eq!(client.state(), State::Connected);
            assert!(count() > before + 2, "each session's record keys");
        }
        drop((client, server));
        assert_eq!(count(), before + 2);
    }
    // A session dropped in the middle of its handshake.
    let client = Dtls::new(Role::Client, ours.clone(), &theirs.fingerprint(), 0).expect("a client");
    drop(client);
    assert_eq!(count(), before + 2);
    drop(ours);
    assert_eq!(count(), before + 1);
    drop(theirs);
    assert_eq!(count(), before);
}
