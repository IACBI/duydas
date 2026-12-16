# 0051. STUN messages for ICE, with MESSAGE-INTEGRITY and FINGERPRINT

- Status: Accepted
- Date: 2026-12-17

## Context

Voice runs between each client and the server's SFU. Before DTLS-SRTP can start, ICE (RFC 8445) has to find a pair of addresses on which the two can reach each other, through NATs and firewalls, and it has to keep checking that the other side still wants the traffic (RFC 7675). Both are done with STUN Binding messages (RFC 8489), sent on the same UDP port as DTLS and SRTP:

- **A connectivity check** is a Binding request. It carries USERNAME (the peer's username fragment, a colon, and the sender's), PRIORITY, ICE-CONTROLLING or ICE-CONTROLLED with a tiebreaker, and USE-CANDIDATE when the controlling side nominates the pair. It is authenticated with short-term credentials: MESSAGE-INTEGRITY, HMAC-SHA-1 under the peer's ICE password (RFC 8445 §7.2.2, §7.3).
- **The answer** is a Binding success response with XOR-MAPPED-ADDRESS, the address the request came from, under the same password. A failure is an error response: 400, 401, 420 with UNKNOWN-ATTRIBUTES, or 487 for a role conflict.
- **Every message ends with FINGERPRINT**, a CRC-32, which ICE requires (RFC 8445 §7.2.4, §7.3). It sets STUN apart from DTLS and RTP on the shared port, together with the first byte (RFC 7983) and the magic cookie.

The ICE agent itself (candidates, pairs, checks, nomination and consent) comes in the next change. This one is the messages it sends and reads.

## Decision

`duydas_voice::stun`, sans-IO: it reads messages from bytes, and writes them as bytes. HMAC-SHA-1 comes from `duydas_sys::crypto` (ADR 0049). CRC-32 is Duydaş's own, a 256-entry table built at compile time.

### Reading

`Message::parse` borrows the bytes and checks, in order:

- **The header.** The first two bits are zero and the magic cookie is there. The length is the rest of the bytes, in whole 32-bit words. Bytes that fail this are `NotStun`: over the shared port, they belong to another protocol.
- **Every attribute fits** in the message, and nothing follows FINGERPRINT.
- **The values of the attributes it knows are in their form.** Addresses are 8 bytes for IPv4 and 20 for IPv6. PRIORITY is 4 bytes, the tiebreakers 8, and USE-CANDIDATE empty. An error class is 3 to 6, with a number under 100. USERNAME, SOFTWARE and an error's reason are UTF-8. MESSAGE-INTEGRITY is 20 bytes, and FINGERPRINT 4. Reading a value later cannot fail.
- **The FINGERPRINT,** if there is one.

Then:

- **What counts.** Only the attributes before MESSAGE-INTEGRITY count. RFC 8489 §9 has everything after it ignored, except FINGERPRINT, so that nothing can be added to a message without breaking its integrity. Of an attribute that appears twice, the first counts (RFC 8489 §14).
- **Integrity.** `Message::verify` checks MESSAGE-INTEGRITY under a key, in constant time through the library. The header's length is set to end at MESSAGE-INTEGRITY, as RFC 8489 §14.5 says. Which key is the caller's to choose, from the username, so integrity is not checked at parse time.
- **Not understood.** `unknown_required` lists the attributes that must be understood (types below 0x8000) and are not. A request with any is answered with 420; any other message is dropped (RFC 8489 §6.3). Unknown attributes that may be ignored are.
- **Addresses** of a family other than IPv4 and IPv6 read as none (RFC 8489 §6.3.3). MAPPED-ADDRESS is read too, since servers older than RFC 5389 send it.
- **FINGERPRINT required.** Whether a message has one is reported, not required at parse time. ICE requires it, and the agent will refuse a message without one: a bit flipped in FINGERPRINT's type turns it into an ignored attribute after MESSAGE-INTEGRITY, and the message then reads as one without a fingerprint.

### Writing

`Writer` builds a message of any class and 12-bit method, with a transaction id. A request or indication gets a new id from `new_transaction`: 96 bits from the library's random generator, since RFC 8489 §5 requires them cryptographically random. A response gets its request's.

- **Padding** is zeros, as RFC 8489 §14 requires. RFC 5769's test messages are padded with spaces, which a receiver must ignore.
- **`finish`** adds MESSAGE-INTEGRITY if a key is given, and always FINGERPRINT.
- **Limits.** USERNAME is under 509 bytes, and SOFTWARE and a reason are under 128 characters. Error codes are 300 to 699, and methods 12 bits. A message holds no more than its 16-bit length counts. Room is kept for MESSAGE-INTEGRITY and FINGERPRINT, so `finish` cannot fail for length.

### Keys

The HMAC key for short-term credentials is the password after RFC 8265's OpaqueString profile (RFC 8489 §9.1.1). ICE's passwords are 22 to 256 characters of letters, digits, `+` and `/` (RFC 8839), which OpaqueString leaves as they are. So the key is the password's bytes, and the caller makes an `HmacSha1` from them once per session.

### Not here

- **Long-term credentials:** REALM, NONCE, USERHASH, PASSWORD-ALGORITHMS, and keys hashed with MD5 or SHA-256. Only TURN needs them, which is part of the Phase 4 gate. Until then, NONCE and REALM are among the attributes not understood.
- **MESSAGE-INTEGRITY-SHA256.** ICE authenticates with MESSAGE-INTEGRITY (RFC 8445 §7.3). A request with MESSAGE-INTEGRITY-SHA256 before MESSAGE-INTEGRITY gets 420, as for any attribute not understood.
- **ALTERNATE-SERVER and RFC 3489's compatibility,** which ICE agents must not use (RFC 8445 §7.3).
- **Retransmission and pacing.** These are the ICE agent's job, by RFC 8445 §14's timers.
- **ICE over TCP (RFC 6544).** It frames STUN differently, and comes with TURN.

## Tests

- **RFC 5769's vectors.** Its request with ICE's attributes, and its IPv4 and IPv6 responses, are read with every value, and verify under its password and not under another. Its request with long-term credentials reads, with NONCE and REALM listed as not understood.
- **Writing.** The same messages, written, are byte for byte RFC 5769's up to MESSAGE-INTEGRITY, with zeros where it has spaces in the padding, and verify. MESSAGE-INTEGRITY and FINGERPRINT are also computed by hand in the test from RFC 8489 §14.5's and §14.7's words, and match.
- **CRC-32** gives the check value of RFC 1952's CRC, 0xCBF43926 for "123456789".
- **Changed bits.** Every bit flipped in RFC 5769's three ICE messages is refused when read as ICE reads them. The one way it can read is a flip in FINGERPRINT's type: the message then has no fingerprint, and verifies.
- **Random changes.** 20,000 messages changed at random never panic, and none but the originals get through with a fingerprint and a matching tag.
- **What counts.** Attributes after MESSAGE-INTEGRITY do not count, even a second MESSAGE-INTEGRITY or one not understood, and the message still verifies. The first of two attributes counts. Attributes not understood are told apart by whether they must be.
- **Both ways.** Every class with methods across the 12 bits, 200 random IPv4 and IPv6 addresses with random transaction ids, errors with UNKNOWN-ATTRIBUTES, and ICE's attributes are written and read back.
- **Refused.** These are refused:
  - messages shorter than the header, with the first bit set, without the cookie, or with a wrong length;
  - attributes past the end, or after FINGERPRINT;
  - each known attribute in the wrong length or form;
  - text that is not UTF-8.
  The writer refuses values over their limits and messages over 65,535 bytes. Filled to the limit, it still finishes, and the message verifies.
- **Transaction ids** differ.

Each of these 26 deliberate breakages fails a test:

- **The header:** the top bits or the cookie not checked, the length not checked against the bytes, the class bits swapped, or the method's bits not moved when read or when written.
- **Attributes:**
  - attributes after FINGERPRINT taken, or one running past the end;
  - attributes after MESSAGE-INTEGRITY counted;
  - attributes that may be ignored taken as ones that must be understood;
  - an IPv4 address's length, PRIORITY's length, USE-CANDIDATE's emptiness or an error's class not checked;
  - the port not XORed when read.
- **FINGERPRINT:** not checked, written without its XOR, or computed with another CRC's polynomial.
- **MESSAGE-INTEGRITY:** checked or written without the header's length adjusted, or checked over the whole message.
- **Writing:** padding not zeros, no room kept for what `finish` adds, the username's limit one byte late, error codes outside 300 to 699 taken, or a method over 12 bits taken.

On the development machine (i5-11400H, release build, medians), a connectivity check with USERNAME, PRIORITY, ICE-CONTROLLING, USE-CANDIDATE and MESSAGE-INTEGRITY takes 2.7 µs to write. Reading it, verifying it and writing the answer takes 4.4 µs, and reading the answer 2.0 µs. Most of that is HMAC-SHA-1 (ADR 0049). At ICE's default pacing of one check every 50 ms (RFC 8445 §14.2), checking and answering costs about 0.02% of one core.

## Consequences

- The ICE agent can be built on this: the client as a full agent and the SFU as a lite one. It comes next, then the DTLS-SRTP handshake, which runs over the pair ICE chooses.
- STUN, DTLS and SRTP share one port. Telling them apart takes the first byte (RFC 7983) and then `Message::parse`. That part belongs to the transport that ties them together.
- TURN, ICE over TCP, and the long-term credentials TURN needs will extend this module in Phase 4.
- Not verified: messages exchanged with another STUN implementation over a network. RFC 5769's vectors pin the format; a live peer waits for the ICE agent.
