# 0120. Voice where UDP is blocked

- Status: Accepted
- Date: 2026-12-28

## Context

Voice goes over UDP, to a port of its own (ADR 0115). Some networks, such as those of offices, schools and hotels, let only web traffic out. There the user can read and write in the app, but not join a call (ADR 0116). The usual ways around that are a TURN server (RFC 8656) and ICE over TCP (RFC 6544).

## Decision

**If voice has no way over UDP, it goes through a WebSocket to the server's web address,** `/v1/voice`. Whoever is signed in reaches that address, or they would not be signed in.

**What goes through it is the same as over UDP:** each binary message is one datagram, with its ICE check, its DTLS handshake or its encrypted voice. So a proxy in between, which ends the TLS, passes on voice that it cannot read. One that changes what goes through it could: the fingerprints by which the two ends know each other go through the same proxy (ADR 0053), as do the messages. Over UDP it would have to be on the way of the voice as well.

### Which way is taken

**ICE decides, as between any two ways.** The WebSocket is one more pair of candidates with the lowest priority. Their addresses are from `100::/64`, which no network carries (RFC 6666), and stand only for the two ends of it.

**UDP comes first.** The client opens the WebSocket only if ICE has not chosen a way over UDP within a second, or at once if no address of the machine reaches the server. If UDP works after all before ICE has chosen, UDP is taken and the WebSocket is closed. Most calls never open one.

**A call stays with the way that it has.** If the WebSocket breaks, or nothing comes through it for 12 seconds, the client opens another one, and the same call goes on through it. If nothing comes back within ICE's 30 seconds, the client joins anew and begins from the start (ADR 0116).

### Who may open it

**`CallJoined` brings a ticket:** 32 random bytes that belong to the user's place in the call. The client sends it as the bearer token of the WebSocket's request. The server knows it without asking the database, and it ends with the place. The access token is not used, as it would not say which place this is about.

**One place has one WebSocket.** A second one with the same ticket takes the place of the first, as the client may have lost that without the server knowing yet.

### Not too late, and not too much

**Voice that would come late is dropped.** TCP keeps everything in order, so a lost packet holds up what comes after it. So each end sends nothing more while more than 8 KiB wait to go out, about two seconds of one voice, and has the system keep only about as much below that. Voice is better lost than late, and the jitter buffer hides gaps. What waited while there was no WebSocket is thrown away once there is one again.

**A client can send 100 datagrams a second,** and 200 at once, which is twice what voice takes. The server drops what comes beyond that, and another WebSocket does not change it. What waits for the server's event loop has a limit too.

## Alternatives

- **TURN.** A second server to install, with a port and passwords of its own. On port 443 it would need an address of its own as well, since the web server has that port. Its messages would be larger, and there is a whole protocol to write.
- **ICE over TCP.** Less to write than TURN, but it needs another open port, and the networks that this is about block all but a few ports.
- **The gateway's own WebSocket.** It is there already, but a page of old messages would hold the voice up, and the other way round.
- **Only the WebSocket, and no UDP.** Simpler, and worse for everybody else, as every network loses a packet now and then.
- **HTTP/3 or WebTransport.** Both go over UDP.

## Limits

- **The server's event loop carries this voice,** which UDP does not need. While many clients connect at once, it can come late, and some of it gets lost.
- **On a long line, a call where many speak at once has gaps,** as so little may be on its way. By calculation that begins at about six speakers with 200 ms there and back. It was not measured.
- **On a line that loses packets,** voice through the WebSocket has more gaps than over UDP, as each loss holds up what is behind it.
- **A network that only lets the web out through a proxy** that has to be set in the system does not work, as the app does not know such proxies yet.
- **A reverse proxy has buffers of its own,** which the server does not know of. On a slow line, voice can come later than the two seconds above for that.
- **The server still needs its UDP port** for all others.

## Tests

- **ICE** with a tunnel beside UDP, and with UDP blocked. A whole call also with nothing but the tunnel.
- **The client's end** against a stand-in: a WebSocket that breaks, one that takes nothing, a ticket that is refused, and leaving while it connects, waits or is open.
- **From end to end** with PostgreSQL: two clients that get no answer over UDP hear each other through TLS and the real server, and come back after all connections were cut.
- **Not tried:** a network that really blocks UDP, a proxy in between, and a client that takes nothing from the server's end.
