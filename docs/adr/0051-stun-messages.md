# 0051. STUN messages for ICE, with MESSAGE-INTEGRITY and FINGERPRINT

- Status: Accepted
- Date: 2026-12-17

## Context

Voice runs between each client and the server's SFU. Before DTLS-SRTP can start, ICE (RFC 8445) has to find a pair of addresses on which the two can reach each other, through NATs and firewalls. It then has to keep checking that the other side still wants the traffic (RFC 7675). Both are done with STUN Binding messages (RFC 8489), sent on the same UDP port as DTLS and SRTP:

- **A connectivity check** is a Binding request. It carries:
  - USERNAME: the peer's username fragment, a colon, and the sender's;
  - PRIORITY;
  - ICE-CONTROLLING or ICE-CONTROLLED, with a tiebreaker;
  - USE-CANDIDATE, when the controlling side nominates the pair.

  It is authenticated with short-term credentials: MESSAGE-INTEGRITY, HMAC-SHA-1 under the peer's ICE password (RFC 8445 §7.2.2, §7.3).
- **The answer** is a Binding success response under the same password. It carries XOR-MAPPED-ADDRESS, the address the request came from. A failure is an error response: 400, 401, 420 with UNKNOWN-ATTRIBUTES, or 487 for a role conflict.
- **Keepalives** are Binding indications, with no authentication (RFC 8445 §11).
- **FINGERPRINT.** Checks and their answers end with FINGERPRINT, a CRC-32, which ICE requires (RFC 8445 §7.2.4, §7.3). On the shared port, three things set STUN apart from DTLS and RTP: FINGERPRINT, the first byte (RFC 7983) and the magic cookie.

The ICE agent itself (candidates, pairs, checks, nomination and consent) comes in the next change. This one is the messages it sends and reads.

## Decision

`duydas_voice::stun`, sans-IO: it reads messages from bytes, and writes them as bytes. HMAC-SHA-1 comes from `duydas_sys::crypto` (ADR 0049). CRC-32 is Duydaş's own, a 256-entry table built at compile time.

### Reading, in two steps

**`Message::parse`** borrows the bytes and checks them, in this order:

1. **The header.** The first two bits are zero and the magic cookie is there. The length is the rest of the bytes, in whole 32-bit words. Bytes that fail this are `NotStun`: over the shared port, they belong to another protocol. The walk over attributes relies on the whole words: without that check, a crafted packet would make it index past the end.
2. **Every attribute fits** in the message, and nothing follows FINGERPRINT.
3. **The values it reads are in their form,** for the attributes before MESSAGE-INTEGRITY:
   - addresses are 8 bytes for IPv4 and 20 for IPv6;
   - PRIORITY is 4 bytes, the tiebreakers 8, and USE-CANDIDATE empty;
   - an error's class is 3 to 6, with a number under 100;
   - UNKNOWN-ATTRIBUTES is whole 16-bit types, and USERNAME is UTF-8;
   - MESSAGE-INTEGRITY is 20 bytes, and FINGERPRINT 4.

   Reading a value later cannot fail. SOFTWARE and an error's reason are for diagnostics only. If one is not UTF-8, it reads as none, and the message is not dropped over it.
4. **The FINGERPRINT,** if there is one.

A parsed `Message` shows only what is needed to choose a key and route it: its class, method, transaction id and username, and whether it has FINGERPRINT and MESSAGE-INTEGRITY. Its username is not authenticated yet.

**`Message::verify`** checks it as ICE takes it:

- It must have FINGERPRINT, or the result is `Fingerprint`.
- Its MESSAGE-INTEGRITY must match under the key, or the result is `Integrity`. The comparison is in constant time, in the library. The header's length is set to end at MESSAGE-INTEGRITY, as RFC 8489 §14.5 says.
- The key is the caller's to choose. For a request, it comes from the username. For a response, it is the one the request went out under. Responses carry no USERNAME (RFC 8489 §9.1.3).

Only the `Verified` message that `verify` returns gives the attributes. This way the ICE agent cannot act on what a forger wrote:

- a nomination;
- a tiebreaker that would start a role conflict;
- a mapped address.

RFC 8489 §9.1.4 has an unauthenticated response over UDP discarded anyway. A keepalive has no integrity to verify, and the agent needs nothing but its class and method.

On a `Verified` message:

- **What counts.** Only the attributes before MESSAGE-INTEGRITY count. RFC 8489 §9 has everything after it ignored but MESSAGE-INTEGRITY-SHA256 and FINGERPRINT. This module does not read MESSAGE-INTEGRITY-SHA256 (below), so it ignores that too, as an RFC 5389 agent does. Nothing that counts can be added without breaking the integrity.

  Attributes added after it, with FINGERPRINT recomputed, still verify and are ignored. This is why `Message` does not hand out its raw bytes.
- **Duplicates.** Of an attribute that appears twice, the first counts (RFC 8489 §14).
- **Not understood.** `unknown_required` lists, each once, the attributes that must be understood (types below 0x8000) and are not. A request with any is answered with 420. Any other message is dropped (RFC 8489 §6.3). Unknown attributes that may be ignored are.
- **Addresses** of a family other than IPv4 and IPv6 read as none (RFC 8489 §6.3.3).
- **MAPPED-ADDRESS** is understood but not read. RFC 8489 §14.1 has servers send it only to RFC 3489's clients, whose messages have no magic cookie, and ICE does not support RFC 3489 (RFC 8445 §7.3). It is understood so that a response carrying it anyway is not dropped.
- **An error's code** ignores its reserved bits, as RFC 8489 §14.8 says.

### Writing

`Writer` builds a message of any class and 12-bit method, with a transaction id:

- A request or indication gets a new id from `new_transaction`. That is 96 bits from the library's random generator, since RFC 8489 §5 requires them cryptographically random.
- A response gets its request's id.

The attributes:

- **The known ones** go through their own methods, which keep them in form: USERNAME, SOFTWARE, XOR-MAPPED-ADDRESS, PRIORITY, USE-CANDIDATE, the two tiebreakers, ERROR-CODE and UNKNOWN-ATTRIBUTES. `attribute` writes only types this module does not know.
- **IPv4-mapped addresses.** A dual-stack socket reports an IPv4 peer as an IPv4-mapped IPv6 address. That goes out as IPv4, as it came.
- **Padding** is zeros, as RFC 8489 §14 requires. RFC 5769's test messages are padded with spaces, which a receiver must ignore.
- **`finish`** adds MESSAGE-INTEGRITY if a key is given, and always FINGERPRINT.
- **Limits:**
  - USERNAME is under 509 bytes, counted in bytes;
  - SOFTWARE and a reason are under 128 characters;
  - error codes are 300 to 699, and methods 12 bits;
  - the attributes fit in the 65,532 bytes the header's 16-bit length counts in whole words. Room is kept for MESSAGE-INTEGRITY and FINGERPRINT, so `finish` cannot fail for length.

### Keys and credentials

The HMAC key for short-term credentials is the password after RFC 8265's OpaqueString profile (RFC 8489 §9.1.1). ICE's passwords are 22 to 256 characters of letters, digits, `+` and `/` (RFC 8839), and OpaqueString leaves those unchanged. So the key is the password's bytes, and the caller makes an `HmacSha1` from them once per session.

The same holds for usernames, made of username fragments of 4 to 256 such characters. That grammar comes from SDP. Duydaş's own signalling must therefore make and accept only such credentials, and the ICE agent refuses others rather than applying OpaqueString. Two fragments and a colon must also stay under USERNAME's 509 bytes, so Duydaş's fragments are kept well under 254 characters.

### Not here

- **Long-term credentials:** REALM, NONCE, USERHASH, PASSWORD-ALGORITHMS, and keys hashed with MD5 or SHA-256. Only TURN needs them, and TURN is part of the Phase 4 gate. Until then, NONCE and REALM are among the attributes not understood.
- **MESSAGE-INTEGRITY-SHA256.** ICE authenticates with MESSAGE-INTEGRITY (RFC 8445 §7.3). RFC 8489 §9.1.2 lets an agent send only that when its usage says so.
  - After MESSAGE-INTEGRITY, where RFC 8489 puts it, MESSAGE-INTEGRITY-SHA256 is ignored, and an answer carries MESSAGE-INTEGRITY alone, as from an RFC 5389 agent.
  - Before it, it is an attribute not understood, and a request gets 420.
  - Alone, it leaves the message without MESSAGE-INTEGRITY, which does not verify.
- **ALTERNATE-SERVER and RFC 3489's compatibility.** ICE agents must not use them (RFC 8445 §7.3).
- **Unauthenticated Binding responses,** such as a public STUN server's, which full ICE uses to gather server-reflexive candidates (RFC 8445 §5.1.1.2). The client reaches the SFU's public address, where its own reflexive address is learnt as a peer-reflexive candidate from the checks, so nothing needs one yet. RFC 8445 §5.1.1.2 recommends having the gathering in place even when it is switched off; it comes with TURN, which needs the same servers.
- **Retransmission and pacing.** These belong to the ICE agent, by RFC 8445 §14's timers.
- **ICE over TCP (RFC 6544).** It frames STUN differently, and comes with TURN.

## Tests

- **RFC 5769's vectors.**
  - Its request with ICE's attributes, and its IPv4 and IPv6 responses, are read with every value. They verify under its password and not under another.
  - Its request with long-term credentials reads, and does not verify, since it has no FINGERPRINT.
- **Writing.** The same messages, written, are byte for byte RFC 5769's up to MESSAGE-INTEGRITY, with zeros where it has spaces in the padding, and they verify. MESSAGE-INTEGRITY and FINGERPRINT are also computed by hand in the test from RFC 8489 §14.5's and §14.7's words, and match.
- **CRC-32** gives the check value of RFC 1952's CRC: 0xCBF43926 for "123456789".
- **Changed bits.** Every bit flipped in RFC 5769's three ICE messages is refused. A flip in FINGERPRINT's type turns it into an ignored attribute: such a message reads, without a fingerprint, and does not verify.
- **Integrity on its own.** FINGERPRINT is no defence, since anyone can recompute it. So the bits before it, the tag's included, are flipped again with FINGERPRINT made to match. Every one that still parses fails MESSAGE-INTEGRITY, and that is more than the tag's 160 bits in each message.
- **Random changes.** 20,000 messages changed at random never panic, and none but the originals verify.
- **What counts.**
  - Attributes after MESSAGE-INTEGRITY do not count, even a second MESSAGE-INTEGRITY or one not understood, and the message still verifies.
  - The first of two attributes counts.
  - Attributes not understood are listed once each, told apart by whether they must be understood. MAPPED-ADDRESS is not among them.
- **Both ways.** These are written and read back:
  - every class, with methods across the 12 bits;
  - 200 random IPv4 and IPv6 addresses, with random transaction ids, and an IPv4-mapped address, which goes out as IPv4;
  - errors, with UNKNOWN-ATTRIBUTES, reserved bits set and a reason that is not UTF-8;
  - ICE's attributes;
  - a SOFTWARE that is not UTF-8.
- **Refused.** These are refused:
  - messages shorter than the header, with either top bit set, without the cookie, or with a wrong length, including one not in whole words that matches its bytes;
  - attributes past the end, or after FINGERPRINT;
  - each attribute it reads in the wrong length or form, including a username that is not UTF-8.

  The writer refuses values over their limits, the username's counted in bytes, and known types through `attribute`. Filled to the limit, it still finishes, and the message verifies.
- **Transaction ids** differ.

Each of these 37 deliberate breakages fails a test:

- **The header:**
  - either top bit, or the cookie, not checked;
  - the length not checked against the bytes, or not required in whole words;
  - the class bits swapped;
  - the method's bits not moved when read or when written.
- **Attributes:**
  - attributes after FINGERPRINT taken, or one running past the end;
  - attributes after MESSAGE-INTEGRITY counted;
  - attributes that may be ignored, or type 0x8000, taken as ones that must be understood;
  - the same unknown type listed twice;
  - an IPv4 address's length, PRIORITY's length, USE-CANDIDATE's emptiness or an error's class not checked;
  - an error class's reserved bits read;
  - a malformed SOFTWARE dropping the message;
  - the port not XORed when read.
- **FINGERPRINT:**
  - not checked, or not required to verify;
  - written without its XOR, or computed with another CRC's polynomial.
- **MESSAGE-INTEGRITY:**
  - checked or written without the header's length adjusted;
  - checked over the whole message, or on only 4 of its 20 bytes.
- **Writing:**
  - padding not zeros, or no room kept for what `finish` adds;
  - the username's limit one byte late, or counted in characters;
  - known types written raw;
  - IPv4-mapped addresses written as IPv6;
  - error codes outside 300 to 699, or a method over 12 bits, taken.

The cost was measured on the development machine (i5-11400H, release build, medians of three runs). The check carries USERNAME, PRIORITY, ICE-CONTROLLING, USE-CANDIDATE and MESSAGE-INTEGRITY.

- Writing the check takes 1.8 to 2.1 µs.
- Reading it, verifying it and writing the answer takes 2.9 to 3.4 µs.
- Reading the answer takes 1.4 to 1.6 µs.

Most of that is HMAC-SHA-1 (ADR 0049). ICE's default pacing is one check every 50 ms (RFC 8445 §14.2). At that pace, checking and answering cost about 0.015% of one core for one agent while it checks. After that, consent checks come only every few seconds (RFC 7675).

## Consequences

- The ICE agent can be built on this: the client as a full agent and the SFU as a lite one. It comes next, then the DTLS-SRTP handshake, which runs over the pair ICE chooses.
- STUN, DTLS and SRTP share one port. Telling them apart takes the first byte (RFC 7983), then `Message::parse`. That belongs to the transport that ties them together.
- TURN, ICE over TCP and the long-term credentials TURN needs will extend this module in Phase 4.
- Not verified: messages exchanged with another STUN implementation over a network. RFC 5769's vectors pin the format; a live peer waits for the ICE agent.
