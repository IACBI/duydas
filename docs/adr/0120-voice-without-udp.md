# 0120. Voice where UDP is blocked

- Status: Proposed
- Date: 2026-12-28

## Context

Voice goes over UDP, to a port of its own (ADR 0115). Some networks, such as those of offices, schools and hotels, let only web traffic out. There the user can read and write in the app, but not join a call (ADR 0116). The usual ways around that are a TURN server (RFC 8656) and ICE over TCP (RFC 6544).

## Decision

**If voice has no way over UDP, it goes through a WebSocket to the server's web address,** `/v1/voice`. Whoever is signed in reaches that address, or they would not be signed in.

**What goes through it is the same as over UDP:** each binary message is one datagram, with its ICE check, its DTLS handshake or its encrypted voice. So the client and the server know each other by the same keys, and a proxy in between, which ends the TLS, cannot listen.

### Which way is taken

**ICE decides, as between any two ways.** The WebSocket is one more pair of candidates with the lowest priority. Their addresses are from `100::/64`, which no network carries (RFC 6666), and stand only for the two ends of it.

**UDP comes first.** The client opens the WebSocket only if a second has passed without a way over UDP. If UDP works after all until ICE has chosen, UDP is taken and the WebSocket is closed. Most calls never open one. A call stays with the way that it has. If that breaks, the client joins anew and begins from the start.

### Who may open it

**`CallJoined` brings a ticket:** 32 random bytes that belong to the user's place in the call. The client sends it as the bearer token of the WebSocket's request. The server knows it without asking the database, and it ends with the place. The access token is not used, as it would not say which place this is about.

**One place has one WebSocket.** A second one with the same ticket takes the place of the first, as the client may have lost that without the server knowing yet.

### Not too late, and not too much

**Voice that would come late is dropped.** TCP keeps everything in order, so a lost packet holds up what comes after it. If more than 16 KiB wait for a client, about two seconds of one voice, what comes next for it is not sent. Voice is better lost than late, and the jitter buffer hides gaps.

**A client can send about as much as over UDP.** Beyond that the server drops what comes before it gets to the voice thread, whose queue has no limit of its own.

## Alternatives

- **TURN.** A second server to install, with a port and passwords of its own. On port 443 it would need an address of its own as well, since the web server has that port. Its messages would be larger, and there is a whole protocol to write.
- **ICE over TCP.** Less to write than TURN, but it needs another open port, and the networks that this is about block all but a few ports.
- **The gateway's own WebSocket.** It is there already, but a page of old messages would hold the voice up, and the other way round.
- **Only the WebSocket, and no UDP.** Simpler, and worse for everybody whose network does not lose nothing.
- **HTTP/3 or WebTransport.** Both go over UDP.

## Limits

- **On a line that loses packets,** voice through the WebSocket has more gaps than over UDP, as each loss holds up what is behind it.
- **A network that only lets the web out through a proxy** that has to be set in the system does not work, as the app does not know such proxies yet.
- **The server still needs its UDP port** for all others.
