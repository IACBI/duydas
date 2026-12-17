# 0054. The transport: STUN, DTLS and SRTP on one port, for one peer

- Status: Accepted
- Date: 2026-12-17

## Context

The parts of a call's transport are built:

- the ICE agent finds a path between a client and the SFU, and keeps the peer's consent on it (ADR 0052);
- the DTLS-SRTP handshake authenticates the two ends and agrees SRTP's keys (ADR 0053);
- SRTP protects voice under those keys (ADR 0050).

WebRTC carries all three on one port, one 5-tuple per peer, and tells them apart by the datagram's first byte (RFC 7983, updated by RFC 9443). RTP and RTCP share it too, told apart by their second byte (RFC 5761). Each part leaves the caller duties:

- ICE leaves sockets, gathering and demultiplexing to the caller (ADR 0052).
- DTLS-SRTP leaves the caller to pass a session DTLS only from the path ICE selected. That is what makes the SFU's lack of cookies safe (ADR 0053).
- The SFU's session is to be dropped once the client's first SRTP packet opens (ADR 0053).

This ADR ties the parts together for one peer.

## Decision

`duydas_voice::transport::Transport`, sans-IO. It wraps an ICE `Agent` the caller made, and the end's DTLS `Certificate`. The agent's mode fixes the role: a full agent's end, the client's, is the DTLS client, and a lite agent's, the SFU's, the server.

- **Signalling.** The caller signals the agent's credentials and candidates, and the certificate's fingerprint. `set_remote` takes the peer's, all at once, and ICE starts. The agent must be new, with no peer set: `set_remote` gives it the peer's credentials.
- **In.** `receive` takes a datagram with the local socket address it came in on, the address it came from, and the time. It gives back an RTP or RTCP packet of the peer's that opened, borrowed from a buffer the transport reuses, so steady voice costs no allocation.
- **Out.** `poll_transmit` gives STUN and DTLS datagrams, each with the socket to send from and the address. `send_rtp` and `send_rtcp` take the time, and handle what fell due first, so that voice does not go after consent lapsed. They protect voice into the caller's buffer and give the path to send it on, so that voice goes without a queue, and once the buffers have grown, without an allocation. The SFU's caller must drain `poll_transmit` before its first voice, so that its last flight goes first; voice that reaches a client still in the handshake is dropped.
- **Time and events.** `poll_timeout` is the earliest of ICE's, DTLS's and, on the SFU, the end of a silent client's call (below). `poll_event` gives `Connected`, `Failed` with why (no path, the handshake, or the cryptography library), and `Disconnected`.

Sockets, clocks and signalling are the caller's, as for the parts.

### Telling datagrams apart

By the first byte, as RFC 9443 §3 has it. It drops only the values it assigns to nothing; Duydaş uses none of the other protocols, and drops them too.

| First byte | What | Here |
|---|---|---|
| 0 to 3 | STUN | to the ICE agent |
| 20 to 63 | DTLS | to the session |
| 128 to 191 | RTP or RTCP | opened under SRTP |
| 4 to 15 (assigned to nothing), 16 to 19 (ZRTP), 64 to 79 (TURN channels, or QUIC), 80 to 127 and 192 to 255 (QUIC) | not used | dropped |

RTCP's packet types are where RTP's marker bit and payload type are. RFC 5761 §4 keeps RTP off payload types 64 to 95, so a second byte from 192 to 223 is RTCP and any other is RTP. A datagram of one byte from 128 to 191 is neither, and is dropped. Sending refuses RTP with a payload type from 64 to 95, with or without the marker bit, and RTCP with a packet type outside 192 to 223 (`Error::Kind`). With the marker bit, such RTP would be taken for RTCP. `rtp::write` already refuses such payload types; the check is for packets the SFU passes on as they came.

### Order

- **ICE first.** The client checks, and nominates a pair, as ADR 0052 has it.
- **DTLS on the selected path.** The SFU selects the path when the nomination comes, and starts its server session. The client selects it when the nomination's answer comes, and says hello, so the hello reaches the SFU a round trip after the SFU selected.
- **Checks before signalling.** The client's checks go straight to the SFU, while its signalling goes through the server, so they can come first. The SFU's agent answers them and may select the path (ADR 0052), but its session needs the client's fingerprint: the handshake then starts when `set_remote` gives it. The client's hello, dropped meanwhile, goes again on the handshake's timer (ADR 0053).
- **Voice once keyed.** When the handshake is done, SRTP's contexts are made from its keys, and `Connected` says voice may go. On a network with 20 ms each way the client connects at 170 ms. ICE takes 90 ms: a check, and Ta after it the nomination, each a round trip. The handshake takes two round trips more. The SFU connects at 150 ms, when the client's last flight arrives.

### What is taken from where

- **STUN** goes to the agent from anywhere: checks come before a path exists, and the agent answers or drops them as ADR 0052 says.
- **DTLS, RTP and RTCP** are taken only from the selected path: on the socket it uses, from the address at its other end. IPv4-mapped addresses, as a dual-stack socket reports them, are taken as IPv4, as ICE takes them.
  - So a server session answers only the address the nomination came from, and nominating takes the SFU's password, which only signalling carries.
  - That does not prove the address (ADR 0052): a client that holds the password can nominate a victim's address, sending from it, and then send hellos from it too. Each hello with a new record number makes the session send its flight again, about 1 KiB, some six times what came. So a session answers at most 64 DTLS datagrams. A handshake needs well under 64: each end sends each of its flights seven times at most, and answers no more often than the other sends. Only datagrams that get an answer count: junk, which a session drops, cannot use the cap up and starve the handshake. A call can then make the SFU send a victim about 64 KiB, and its own retransmissions, once; another needs signalling again.
  - Voice that would open, from anywhere else, is dropped without being opened. So it costs no decryption, and it does not move SRTP's replay window.
- **Before a datagram is taken, timers that fell due are handled**, as the agent does with its own packets. A datagram handed in after the peer's consent lapsed, before the timeout was handled, finds it lapsed.
- **After the end,** connected or not, nothing is taken but STUN, and nothing goes but the agent's answers: a 403 to each check of a client whose consent the SFU revoked. Datagrams queued before the end and not yet sent are dropped, as the agent drops its own, but for a fatal alert the session queued on a failure. Any failure revokes ICE's consent too, so neither end keeps checking or sending keepalives.

### The handshake's sessions

- **A peer that closes the handshake** before its keys are taken, even in the datagram that finishes it, fails it as `Handshake(Alert)`: the keys went with the session. Once connected, should the SFU's session close or fail, the session is dropped and the call goes on: the keys are taken, and nothing the call needs is left in it.
- **The client drops its session** as soon as the handshake is done. It sends the last flight but one, and connects only once the SFU's last flight came, so nothing it needs comes after.
- **The SFU keeps its session** until a packet of the client's opens under the keys, RTP or RTCP. Until then the client may not have the SFU's last flight, and may send its own again, which needs the answer again. A packet that opens shows the client has the keys. A changed or forged one does not count. This frees about 17 KiB per client (ADR 0053) for the length of the call.
- **No `close_notify`.** Both sessions are gone by the end of a call, so the alert would reach nothing. A call ends through ICE: `close` revokes consent (RFC 7675 §5.2). On the SFU, that answers the client's next consent check, at most 6 s away, with a 403, which stops it at once. A client that closes just stops checking, and the SFU lets it go after 30 s. Telling the server that one is leaving is signalling's, and an RTCP BYE is the media layer's.

### A client that sends nothing

ADR 0052 leaves one check to the transport. The SFU's lite agent counts a client's consent check only once, remembering the last 64. A recording of more than 64, replayed in a loop, would keep the agent listening, and voice going to the client's old address. A replayed packet does not open under SRTP (ADR 0050), and a client is to send RTCP every few seconds: RFC 3550 §6.2 recommends a minimum interval of 5 s, which it randomizes.

So the SFU ends a call when no packet of the client's has opened for 30 s, as long as ICE gives a client without checks. Before the first packet it waits 123 s from when it connected. The client may still be in the handshake that long: the SFU connects when the first copy of the client's last flight comes, and the client sends it again until the answer comes, for up to 123 s after it first sent it (ADR 0053). The 123 s wait holds until a packet of the client's has opened, even if the SFU's session ends first. Ending the call revokes ICE's consent, as `close` does. The client must therefore send RTCP even while muted; sending it is the media layer's, which comes with the audio spike.

### Failures

- **No path:** ICE failed (`Failure::NoPath`), at 39.5 s on the client and 40 s on the SFU (ADR 0052).
- **The handshake:** another certificate, an alert, no SRTP, or a peer that answers ICE but never DTLS (`Failure::Handshake`, with the session's reason). The last is given up 123 s after the handshake starts, at both ends (ADR 0053).
- **The cryptography library** failing to start the handshake or to make SRTP's contexts (`Failure::Crypto`).
- **Disconnected:** the peer's consent lapsed, the peer revoked it with a 403, `close` was called, or, on the SFU, no packet of the client's opened for 30 s, or 123 s before the first (above). Should ICE fail once the handshake has started, which only a failure of the cryptography library can cause, that counts as `Disconnected` too. SRTP's contexts are dropped, and voice can no longer be sent.

All of these are final, as ICE's are, and none leaves ICE running. A failure on the SFU revokes consent, so a client still in the handshake may hear the 403 before the alert, if the alert was lost, and end as `Disconnected` rather than `Failed`; either way it stops. Another attempt takes another transport, with new ICE credentials (RFC 7675 §5.1).

### Left out

- **Many peers on one port.** An SFU serves its clients on one socket. Telling them apart, first by the USERNAME of their STUN checks and then by the path, belongs to the SFU, with the server.
- **Gathering and sockets.** Finding the host's addresses and binding sockets come with the audio spike (ADR 0019, to be revised for the in-house parts), which runs a call end to end.
- **ICE restarts.** A new path takes a new transport.
- **TURN, and other media.** TURN waits for Phase 4 (ADR 0052). There is one audio stream.

## Tests

Seventeen unit tests. Fifteen run on a simulated network with 20 ms each way that can lose datagrams, change them, or be cut; one more passes datagrams between the ends by hand, to hold signalling back. Losses and changes are drawn apart for each side and each kind of datagram: consent checks go at random times, and a draw shared with them would make the handshake's losses differ from run to run. One more test runs a call over real sockets.

- **Telling datagrams apart.** Every first byte goes where RFC 9443 sends it, and every second byte where RFC 5761 does. Real RTP and RTCP are told apart.
- **A call.** Each end connects at the time worked out above (the SFU at 150 ms, the client at 170 ms), on the expected path. 50 RTP packets each way, and an RTCP packet, arrive as sent. The client's session is gone at once, and the SFU's once the client's first packet opens.
- **The SFU's last flight lost.** The client sends its own again after a second and connects at 1.17 s. A forged packet does not end the SFU's session; RTCP that opens does, as RTP does.
- **Checks before signalling.** The SFU's agent selects the path, with no session yet; `set_remote` starts it, and the call connects. `set_remote` again is refused.
- **The selected path only.** A hello from another address, or to another local socket, gets no answer. Voice from another address is dropped. An IPv4-mapped address counts as the IPv4 one.
- **Replays and changes.** A replayed or changed packet does not open. A fatal alert in the clear, sent to the SFU while it still holds its session, changes nothing: the client's last flight, sent again, is still answered.
- **The cap.** 100 junk DTLS datagrams get no answer and use up nothing. The client's hello, then sent 100 times with new record numbers, gets the SFU's flight 64 times, and then nothing.
- **Sending.** Before the handshake is done, and after the end, sending fails with `NotConnected`, and so it does once consent lapsed, before the timeout is handled. Packets of the wrong kind fail with `Kind`, and a malformed one with SRTP's error. Nothing is written to the buffer on an error.
- **Failures.**
  - Another certificate fails the client with `Fingerprint`, and the SFU with `Alert`. ICE stops at both ends: after 6 s neither sends anything, and neither has a timer.
  - A cut network fails ICE at 39.5 s and 40 s.
  - A peer that drops all DTLS is given up 123 s after the handshake starts, at both ends, after seven hellos.
- **Consent.**
  - Cut after connecting, the client stops at 30.09 s and the SFU at 30.07 s: 30 s after the last answer and the last check.
  - A packet handed in after the lapse, before the timeout is handled, is not taken. Neither is the client's last flight sent again, which the SFU answered before the lapse.
  - Closed by the SFU, the client stops at its next consent check. A client closed before its first check was sent sends nothing.
- **A silent client.** One that sends nothing is let go by the SFU 123 s after it connected, and then stops at its next consent check. After a packet, the SFU waits 30 s from it. A client that sends RTCP every 5 s keeps the call for 200 s.
- **Loss.** With 20% loss each way, all of 40 seeds connect, and with the loss lifted they carry voice.
- **Changed datagrams.** In 100 calls, a fifth of the datagrams are changed at random. Nothing panics, and nothing opens that was not sent. At least 50 calls must still connect, and carry at least half the voice sent.
- **Over real UDP.** A test of its own binds two sockets on the loopback interface and runs a call over them. It runs ICE, the handshake and SRTP for real, and 50 RTP packets each way arrive whole and in order.

Of 57 deliberate breakages, each of these 50 fails a test:

- **Telling datagrams apart:** each range of first bytes moved by one, at either end, or widened; RTCP's range of second bytes moved.
- **Roles and signalling:**
  - the roles swapped;
  - the fingerprint not kept, or `set_remote` not starting the handshake;
  - the handshake started without a fingerprint, or twice.
- **Paths:** addresses not made canonical; DTLS or voice taken from anywhere; DTLS sent on the wrong path; a path given before the handshake is done.
- **Order:** the lapse not handled before a datagram is taken or voice is sent; an answer to DTLS left until later; the session's retransmissions ignored.
- **The cap:** none, off by one, nothing counted, or junk counted.
- **Sessions:** the SFU's kept after a packet opens, or dropped on any that looks like one; the client's kept after it connects.
- **Voice:** RTP opened as RTCP, or the kinds given back swapped; RTP or RTCP of the wrong kind sent; payload types 64 to 95 let through.
- **Timers:** ICE's, DTLS's or the silence's left out of `poll_timeout`.
- **A silent client:** 30 s before the first packet, or 123 s after it; the silence never ending the call, or a moment late; packets not counted as heard, or the time counted from before connecting; the client ending calls too.
- **The end:** datagrams queued before it still sent.
- **Events:** `Connected` or `Disconnected` not given, `NoPath` given as another reason, ICE not stopped on a failure, and `close` doing nothing.

Seven fail no test, and are kept for these reasons:

- **It is the same.** The payload type check with the marker bit counted: with the marker set, those payload types make a second byte from 192 to 223, which is taken for RTCP and refused before.
- **Nothing can reach it.**
  - A failure given or the session kept when the SFU's session fails or closes after connecting. Only the client, with the keys, could make it fail, and the client has dropped its own session; a fatal alert in the clear changes nothing, as a test shows. The branch keeps such a failure from ending a good call.
  - A failure or a disconnection given twice: once ended, the agent gives no more events, and `fail` drains those it gave.
- **The simulation does not reach it.** Stale checks kept on a failure: in the simulated calls, what is queued is sent at once, so none is waiting when a handshake fails.
- **Only memory shows it.** The keys kept after the end: no path is given then, so they are not reached; dropping them frees memory.

## Consequences

- **The transport is done** in-house, but for TURN (Phase 4) and the SFU's routing among its clients. A client connects to the SFU in four round trips, the nomination waiting Ta after the first check.
- **Next: the audio spike** (ADR 0019). It gathers the host's addresses, binds the sockets, and runs microphone, noise suppression and echo cancellation, Opus, RTP and this transport to the speaker and back. It measures latency and CPU.
- **The SFU's routing** among its clients on one port comes with the server.
- **Not verified:**
  - A browser on the other end, which also waits for signalling.
  - A real network with NATs between the ends. The simulated network covers ICE's behaviour (ADR 0052), and the loopback test real sockets.
  - IPv6 on real sockets. The loopback test uses IPv4.
