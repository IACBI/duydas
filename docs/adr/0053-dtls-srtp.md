# 0053. DTLS-SRTP: the handshake that authenticates the ends of a call and keys SRTP

- Status: Accepted
- Date: 2026-12-17

## Context

SRTP protects voice once it has master keys (ADR 0050), and the ICE agent finds the path between a client and the SFU (ADR 0052). What is left is the handshake that agrees those keys on that path, and that makes sure each end talks to the peer it expects: DTLS-SRTP (RFC 5764). Each end has a certificate, tells the other its fingerprint over the signalling channel, which TLS to the server will protect (it is not built yet), and the DTLS handshake fails against any other certificate (RFC 5763, RFC 8122).

WebRTC's requirements bound the choices (RFC 8827 §6.5):

- DTLS 1.2 with `TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256` on P-256;
- the SRTP profile `SRTP_AES128_CM_HMAC_SHA1_80`, with no NULL ciphers and no MKI;
- no renegotiation, which is refused with a `no_renegotiation` alert, and no TLS False Start;
- a new key pair for every call by default, and a way to keep one across calls.

ADR 0049 chose Mbed TLS for DTLS. This ADR is the handshake on it.

## Decision

Three layers, sans-IO like the rest of voice:

- **`crates/duydas-sys/crypto/dtls.c`** drives Mbed TLS's DTLS. It keeps the library's structures in C. Rust passes it only integers, pointers and lengths, as with `glue.c`.
- **`duydas_sys::crypto::dtls`** is the safe binding:
  - `Certificate` is a key pair with its certificate;
  - `Dtls` is a session, with times in milliseconds;
  - `KeyingMaterial` is what the handshake exports, wiped when dropped.
- **`duydas_voice::dtls::Session`** takes `Instant`s as the ICE agent does, and turns the exported keys into SRTP's `Outbound` and `Inbound`.

A session takes the DTLS datagrams that came and the time. It gives the datagrams to send, the time it next needs to be woken, and, once connected, the keys. Telling DTLS from STUN and SRTP on the shared port (RFC 7983) is the caller's: the transport, next.

### Roles

Duydaş's topology fixes them, as it fixes ICE's. The client is the DTLS client, which says hello first: RFC 5763's `setup:active`, the one it recommends. The SFU is the server (`passive`). Nothing is negotiated, so there is no role conflict to resolve.

### What is negotiated

Exactly one of each, and the library is built with nothing else:

| | |
|---|---|
| Version | DTLS 1.2 |
| Cipher suite | `TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256` |
| Key exchange | ECDHE on P-256 (`secp256r1`) |
| Signatures | ECDSA on P-256 with SHA-256, for the handshake and the certificates |
| SRTP profile | `SRTP_AES128_CM_HMAC_SHA1_80`, without an MKI |
| Extended master secret | offered and taken (RFC 7627) |

- **Refused or absent:**
  - **Renegotiation** is compiled out. The library then answers a ClientHello or HelloRequest after the handshake with a `no_renegotiation` warning alert, as RFC 8827 asks.
  - **Resumption.** Neither session tickets nor a session cache is compiled in. Every handshake is a full one.
  - **False Start** is not something Mbed TLS does.
  - **DTLS 1.3** (RFC 9147) is not in Mbed TLS.
- **Extended master secret.** Mbed TLS cannot be told to require it from the peer. Both ends here always use it, and OpenSSL did too (below).

**Only AES-CM with HMAC-SHA-1-80.** ADR 0050 prefers the GCM profiles, and RFC 8827 says to favour AEAD. But Mbed TLS's `use_srtp` knows only RFC 5764's four profiles: `mbedtls_ssl_conf_dtls_srtp_protection_profiles` refuses 0x0007 and 0x0008, and it never chooses them from a peer's offer. RFC 8827 requires `SRTP_AES128_CM_HMAC_SHA1_80` of every implementation, so it is the profile that always works. The cost is ADR 0050's 2.4 µs per packet instead of 1.2, about 0.02% of one core for a call. Offering GCM would mean changing the vendored library, or writing the `use_srtp` extension in Duydaş's own code. SRTP supports both already, so only this layer would change.

### Certificates

`Certificate::generate` makes a P-256 key pair in the library's key store (ADR 0049), and a self-signed X.509 v3 certificate for it:

- **Serial.** A positive serial number of 16 bytes with 126 random bits: the top bit is clear for the sign, and the next is set so that it always takes 16 bytes.
- **Name.** Its subject and issuer are `CN=WebRTC`, as browsers write theirs. The certificate names no one: its identity is its fingerprint, and a name or a host in it would only make calls linkable.
- **Validity.** From 2000 to 2099. Mbed TLS is built without a clock (`MBEDTLS_HAVE_TIME_DATE` off), so dates are checked by no one. The validity is there for peers that read it.
- **The private key** never leaves the library, and is destroyed when the certificate is dropped.
- **Sharing.** A certificate is shared through an `Arc`, by as many sessions as hold it. RFC 8827 has a new one made for every call by default, for unlinkability. Its API must also allow keeping one, as RFC 5763 does for continuity. Which to do is the caller's:
  - a client should make one per call;
  - the SFU, whose identity is no secret, can keep one.

### Authentication

- **The fingerprint** is the SHA-256 of the certificate's DER (RFC 8122 §5). It is 32 bytes, and the API takes it as bytes. The signalling that carries it, and any SDP-style text form, come with signalling.
- **Both ends present a certificate.** RFC 5764 §4.1 has the server request the client's. The authentication mode is `REQUIRED` both ways.
- **No CA, no names, no dates.**
  - Mbed TLS verifies a certificate only against a trust anchor or a callback. Here the callback finds no anchor, so the chain is left untrusted.
  - A second callback then looks at the peer's own certificate, at depth 0. If its SHA-256 equals the expected fingerprint, compared in constant time, it clears its flags. If not, the certificate stays untrusted, and the failure says `Fingerprint`.
  - Any certificate above depth 0 is refused. A peer sends its one self-signed certificate.
  - The client checks no host name (`mbedtls_ssl_set_hostname(ssl, NULL)`).
- **Checks that stay.** The library's checks of the key itself are left as they are: its type against the cipher suite, its curve against the groups, its key usage.

### On the wire

- **MTU.** Datagrams are at most 1200 bytes, under IPv6's minimum MTU less its headers, as WebRTC keeps them. The library fragments handshake messages to fit. From its second retransmission on, it drops to 508 bytes (IPv4's 576-byte minimum less its headers), as RFC 6347 §4.1.1.1 asks it to back off.
- **Retransmission.** A flight goes again after 1 s, then after each wait doubled, up to 60 s (RFC 6347 §4.2.4.1). A peer that never answers is given up after 7 sends and 123 s, as `Failure::Timeout`. A server, which has no timer of the library's until it answers a ClientHello, gives up as long after its start if none comes. ICE's consent lapses after 30 s and ends the call first when the peer is gone. A peer that answers STUN but not DTLS holds the call for the full 123 s.
- **Cookies.** The client answers a HelloVerifyRequest, as RFC 6347 §4.2.1 requires of every client. The SFU sends none. A cookie proves the client's address before the server answers at length, against amplification. The transport (next) will pass DTLS only from the path ICE selected, which only the holder of the call's short-term credentials can nominate. Those authenticate the client but do not prove its address (ADR 0052), so a client could still aim the server's first flight, about six times the size of its ClientHello, at another host. RFC 6347 §4.2.1 lets a server skip cookies where amplification is not a problem. Here it is bounded, and needs the call's credentials. Skipping cookies saves a round trip.
- **Invalid records** are dropped, as RFC 6347 §4.1.2.7 says, and replays too (anti-replay, §4.1.2.6). The library does this itself, with one exception: a server waiting for its ClientHello fails on anything else, and on a ClientHello it cannot take, after a fatal alert. That lets a server for many clients start over.
  - A Duydaş session serves one peer, and anyone who can send to its port can send it a datagram. Until it has answered a ClientHello, it drops the alert, starts over and keeps waiting, which loses nothing.
  - A forged ClientHello that the library *can* take, sent from the client's address before the real one, is answered instead of it, and the handshake fails. Only cookies would stop that, by making the sender receive at the address it claims. It takes knowing the path's addresses and ports and getting in first, and costs that call its handshake, nothing more.
  - An empty datagram, which the library would take for the end of a stream, is dropped too.
- **Late datagrams.** A datagram the caller hands in after the timer's deadline, but before it handles the timeout, came while the session waited for it. The library would fire the timer first, and then not read the datagram, or at the last deadline fail with the answer in hand. So the session takes it as having come just before the deadline, and the timeout, if still due, fires after. A flight sent in answer is timed from when the datagram was handed in, so it is not sent again early.
- **After the handshake** a session keeps reading:
  - the client's last flight again, if the server's answer was lost, which the server answers by sending its own last flight again (RFC 6347 §4.2.4);
  - `close_notify`, which closes it;
  - a fatal alert, which fails it;
  - application data, which nothing sends, dropped.

### Keys

- **The exporter.** The keying material is RFC 5705's exporter with the label `EXTRACTOR-dtls_srtp` and no context: 60 bytes, laid out as RFC 5764 §4.2 has it. That is the client's master key (16), the server's (16), the client's master salt (14), then the server's (14).
- **Why it is computed in the glue.** Mbed TLS has an exporter, `mbedtls_ssl_export_keying_material`, but a DTLS server cannot use it after its handshake. The function reads `ssl->transform`, which the server leaves null until data arrives, since it keeps the handshake's transform for sending its last flight again. Called there, it crashes. So the glue takes the master secret and the two randoms from the library's key-export callback during the handshake, and computes the exporter with the library's TLS 1.2 PRF. The function is apart, so that a known-answer test can check it.
- **When keys are given.** Only once connected. The client has its master secret before it has the server's Finished, and gets no keys from it then. The glue's copy of the master secret is wiped when the session closes, fails or is dropped.
- **Directions.** `Session::srtp` gives each end its `Outbound` with its own key and salt, and its `Inbound` with the peer's (RFC 5764 §4.2). It gives them once: a second pair would protect with the same keys again, reusing the key stream. The exported bytes are wiped when the contexts are made.

### Configuration

Following ADR 0049's rule, the options this change uses are enabled, and nothing else:

- **TLS:** `SSL_TLS_C`, `SSL_CLI_C`, `SSL_SRV_C`, `SSL_PROTO_TLS1_2`, `SSL_PROTO_DTLS`, `SSL_DTLS_SRTP`, `SSL_DTLS_ANTI_REPLAY`, `SSL_DTLS_HELLO_VERIFY` and `SSL_EXTENDED_MASTER_SECRET`.
- **The cipher suite:** `KEY_EXCHANGE_ECDHE_ECDSA_ENABLED`, with `SSL_CIPHERSUITES` set to the one suite. TLS 1.3's has since joined it there (ADR 0061), but DTLS sessions still offer only this one.
- **X.509:** `X509_USE_C`, `X509_CRT_PARSE_C`, `X509_CREATE_C`, `X509_CRT_WRITE_C` and `X509_TRUSTED_CERTIFICATE_CALLBACK`.
- **Under them:** PK with parsing and writing, ASN.1 parsing and writing, the message-digest layer, TLS 1.2's PRF, and key derivation.
- **Record buffers** of 4 KiB each way instead of 16 KiB. Handshake messages here are a few hundred bytes, and an SFU holds two buffers per session. TLS has since raised them to 16 KiB in and 8 KiB out, for DTLS sessions too (ADR 0061).

The P-256 keys that ADR 0049 enabled ahead of their use, because MSVC needs a public-key type, are now used.

## Tests

- **The handshake** connects in two round trips, and both ends export the same 60 bytes, which the four parts split in RFC 5764 §4.2's order. A second handshake with the same certificates agrees on other keys.
- **The exporter** gives, for a fixed master secret and pair of randoms, the bytes that an implementation of RFC 5246's PRF independent of Mbed TLS gives. That implementation, outside the repository, reproduces the SHA-256 PRF test vector with `test label` that circulated on the TLS mailing list (RFC 5246 has none).
- **The randoms** the exporter takes are the ClientHello's and the ServerHello's, as read from the datagrams on the wire, on both ends.
- **Certificates:** new each time, a few hundred bytes of DER, version 3, with a positive 16-byte serial number, and the only name in them is `WebRTC`.
- **Datagrams** are at most 1200 bytes, and each is whole DTLS 1.2 records.
- **Fingerprints.** The client expecting another server, the server expecting another client, or a fingerprint one bit off: the end that checks fails with `Fingerprint`, and the other with `Alert`. Neither gives keys.
- **Retransmission.** A client with no answer sends at 0, 1, 3, 7, 15, 31 and 63 s, and fails with `Timeout` at 123 s.
- **Loss.** With 30% of datagrams lost each way, 30 seeded runs all connect, with the same keys on both ends. When the server's Finished is lost, the client gets no keys meanwhile. After its one-second timer it sends its flight again, and the server answers with its Finished again.
- **Duplicates and reordering.** Every datagram twice, and each batch backwards: the handshake completes with the same keys.
- **Garbage.** Datagrams changed at random (bits flipped, cut short, lengthened), in 200 handshakes, never panic, and never leave the two ends with different keys; about half of the handshakes still connect, and at least 50 must. Garbage of lengths from 0 to 5,000 bytes, including some that looks like records, before the ClientHello and after the handshake, changes nothing: no retransmission is needed, and the keys stay. Neither does a ClientHello with DTLS 1.0's version, nor one cut short, before the real one: the server's alert is dropped.
- **Closing.** `close_notify` closes the peer. A closed or failed session gives no keys, waits for nothing and sends nothing more.
- **Keys in the library.** Certificates and sessions, connected, failed or dropped mid-handshake, give back every key they held. This runs in a test binary of its own, so the count is exact.
- **SRTP.** The contexts that each end gets carry 50 packets each way. What an end sends, it cannot open itself. The contexts are given once, and not before the handshake is done, nor after it closes.
- **Late answers.** The server's answer handed in at the client's last deadline, before the timeout is handled, is read, and the handshake completes. Handed in 1.5 s after the first deadline, the client's next flight waits its full second from then.
- **A server never greeted** gives up at 123 s, as `Timeout`, and garbage on the way does not move that.
- **Threads.** Four threads run handshakes at once with the same two certificates.
- **Time.** The first timeout comes a second after the session starts, and not a moment before. A time before the session's start counts as its start, and a time that goes back, to a timeout or with a datagram, fires nothing.

Of 66 deliberate breakages, each of these 53 fails a test:

- **Authentication:**
  - the fingerprint compare inverted, made on 31 bytes, or made on another hash;
  - a match that leaves the library's flags, a mismatch reported as something else;
  - either end's certificate made optional.
- **Timers:**
  - the final delay off by one, a first timeout of 2 s, a last of 30 s;
  - the deadline counted from zero, kept after the handshake, or never given;
  - a timeout that never fires, or fires on a time that went back;
  - a server never greeted that never gives up, gives up a second late, or gives no deadline.
- **Garbage and late datagrams:**
  - an empty datagram taken;
  - cookies on the SFU;
  - garbage before the ClientHello ending the server, or resetting it after it answered;
  - an alert counted as an answer, or the dropped alert sent anyway;
  - a late datagram not read, or its answer timed from the deadline.
- **Sending:** a datagram truncated, left in the queue, or copied into a buffer too short.
- **Keys:**
  - given before the handshake is done;
  - the exporter's label wrong or with its terminating NUL, its randoms swapped, or the captured randoms swapped;
  - a key or salt taken from the wrong place, at either layer;
  - SRTP contexts given twice, or given before the handshake.
- **Closing:** close sends nothing, `close_notify` ignored, a connected session that reads nothing.
- **States and reasons:** their codes shifted, a timeout or an alert reported as another reason.
- **Certificates:** a negative serial, a name on them.
- **Roles and time:** the role ignored, a timeout taken from now and not the epoch, milliseconds rounded up.

Thirteen fail no test, and are kept for these reasons:

- **The library does the same.** It already flags a certificate that no authority vouches for, and one in a chain, as untrusted, so our flags on a mismatch or a chain change nothing. Our flags are defence in depth, and the mismatch flag gives the `Fingerprint` reason.
- **Nothing can reach it.**
  - Keys asked for without the master secret: a connected session always has it.
  - A datagram longer than the MTU queued: the library keeps each to the MTU.
  - A cancelled timer read as running, or a timeout that steps at the intermediate delay: the library reads its timer only at the final one, and steps nothing earlier.
  - A client resetting before it has said hello: only a failure of the random number generator would get it there.
  - An empty record taken as the end of reading: only a peer that encrypts empty records sends one, and Mbed TLS never does.
- **Every entry point does it too.** Time kept after a late datagram, or a datagram's time going back: each call raises the clock first, and a datagram from before the deadline is taken as on time.
- **Only another implementation shows it.** SRTP not checked, an MKI taken, and no alert when SRTP is missing. Mbed TLS never offers an MKI or omits `use_srtp` when configured as here. The interop run against OpenSSL below checked the missing-SRTP case on the wire.

The C glue compiles without warnings at MSVC's `/W4`.

On the development machine (i5-11400H, release build, medians), a certificate takes 4.3 ms to make. A handshake takes 27 ms on one thread for both ends together, with nothing in between.

### Against OpenSSL

On the development machine, over UDP on the loopback interface, a Duydaş session handshook with OpenSSL 3.5.9's `s_server` and `s_client`, with `-dtls1_2 -use_srtp SRTP_AES128_CM_SHA1_80 -keymatexport EXTRACTOR-dtls_srtp -keymatexportlen 60`. Each end had a self-signed P-256 certificate. Both ways:

- **What was negotiated.** OpenSSL reported `ECDHE-ECDSA-AES128-GCM-SHA256`, `SRTP_AES128_CM_SHA1_80`, the group `secp256r1` and the signature `ecdsa_secp256r1_sha256`. As a client it also reported `Extended master secret: yes`.
- **The keys.** OpenSSL printed the same 60 bytes of keying material as the Duydaş session exported.
- **Closing.** It saw Duydaş's `close_notify`.
- **No SRTP.** With OpenSSL at either end not offering `use_srtp`, the Duydaş session failed with `NoSrtp` and gave no keys. OpenSSL reported the fatal `handshake_failure` alert it sent.

This check is not in CI, which has no OpenSSL peer. It needed a test of its own, driving a `Dtls` over a UDP socket, which was removed afterwards; so was the memory measurement below, which held 1000 connected server sessions and read the process's private memory. On Windows, `s_server` services its socket only when its standard input is a console.

## Consequences

- **Next: the transport.** It demultiplexes STUN, DTLS and SRTP on one socket by their first byte (RFC 7983), and passes DTLS to the session only from the path ICE selected. That makes the SFU's lack of cookies safe.
- **Signalling.** The fingerprints have to travel in the signalling. A client makes a certificate for each call, which takes about 4 ms.
- **The SFU's memory.** A connected session takes about 17 KiB, and one waiting for its ClientHello about 14 KiB. That is private memory measured over 1000 sessions on Windows, before TLS made the buffers larger, by about 16 KiB in all (ADR 0061).
  - Mbed TLS keeps a DTLS server's handshake state, with its last flight, until application data arrives. In DTLS-SRTP none ever does.
  - Once the client's first SRTP packet opens, the client has the server's Finished, so nothing will be sent again. The SFU can then drop the session and keep only its SRTP contexts, which frees all of it.
- **GCM** waits for a change to the library, or for a `use_srtp` of Duydaş's own (above).
- **The transport's duties,** from the above: pass a session DTLS only from the path ICE selected, hand in datagrams and handle timeouts as they come, and, for the SFU, drop a session once the client's first SRTP packet opens.
- **Not verified:**
  - A browser on the other end. OpenSSL agrees on the keys, but Chrome's or Firefox's DTLS waits for the transport and signalling.
  - Nothing carries fingerprints yet. The authentication is only as strong as the signalling's TLS, once it exists.
  - The library's handling of a peer that offers an MKI, or chains of certificates, its fall back to 508 bytes, its `no_renegotiation` alert, and its refusal of a client that sends no certificate are known only from reading its code. No peer at hand sends an MKI or a chain, and no test reaches the others.
