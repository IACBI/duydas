# 0060. WebSocket: a server's end that keeps the protocol to itself

- Status: Accepted; where the gateway takes its token changed by ADR 0066
- Date: 2026-12-22

## Context

Events go to clients over a WebSocket (ADR 0004): new messages, presence, and what a call needs before its own transport is there. axum would have brought one (ADR 0005). HTTP/1.1 is there now and can hand over a connection (ADR 0059).

An installation has mostly silent connections, which must not cost much, and channels in which one message goes to a thousand peers. Reverse proxies stand in between, and drop connections on which nothing happens.

## Decision

`duydas_net::websocket` is a server's end of a WebSocket (RFC 6455). `accept` looks at the HTTP request, and `Accept::switch` answers it. From then on `Connection` takes the bytes that came and gives whole messages. As with HTTP, it knows neither sockets nor clocks.

- **The connection keeps the protocol to itself.** It answers pings and closes, puts messages together from their parts, takes off the mask, and tells a peer with a code what it did wrong. A service sees text, bytes, and the close.
- **A message is kept as it comes**, not as its head announces, so a peer that announces much and sends nothing costs nothing. It does not have to fit in the event loop's input (64 KiB). A connection without a half message keeps no buffer.
- **A message for many is written once.** What a server sends has no mask, so the bytes are the same for every peer. `text` and `binary` write them, and the service sends them to each connection that is open.
- **Silent peers are pinged** after 45 s, and dropped if nothing comes within 15 s. By default, nginx drops a connection after 60 s without traffic. Anything that comes counts, not only a pong.
- **Messages have a limit** of 64 KiB unless the service sets another. Files go over HTTP.
- **Closing** waits 5 s for the peer's answer, and keeps nothing of what comes until then.
- **SHA-1 comes from the vendored library** (ADR 0049), through a new `duydas_sys::crypto::sha1`. The handshake uses it to show that the server speaks WebSocket. Nothing secret depends on it.

### What is refused

A request that does not ask for a WebSocket, or that asks for a version other than 13, gets 426 and is told what is wanted. One that is not a `GET`, has a body, or whose key is not 16 bytes in Base64, gets 400. The HTTP connection closes after either: a proxy may believe that there is a WebSocket now, and pass on requests without a look.

A frame without a mask, with bits of an extension, of an unknown kind, or whose length takes more bytes than it has to, closes the connection with 1002. So do parts that do not follow each other, a ping, pong or close that is in parts or over 125 bytes, and a close with a code that none may have. Text that is not UTF-8, also in a close, gives 1007, and a message over the limit 1009.

### Left to the service

- **Who may connect.** `Accept` borrows nothing, so it can wait while another thread looks at the session. A web page can open a WebSocket to any server, and the browser sends that server's cookies along. The gateway will take a token with the request that opens the WebSocket (ADR 0066), and no cookies. A service that uses cookies has to look at `Origin`.
- **Peers that do not read, or slowly.** The service hands on what was written before it reads more. While output waits for a peer, it does not count the peer's silence, as a ping would wait behind that output. The event loop drops a peer that takes nothing at all. `examples/websocket.rs` shows it.
- **Half messages.** A peer that is there may leave one unfinished for as long as it likes. It holds at most as much as a message may have.

## Alternatives

- **Compression** (RFC 7692). Chat messages are short, and Protobuf is compact already. It costs memory for each connection, needs an inflater for hostile input, and compressing secrets together with what an attacker chose can give them away.
- **Subprotocols.** The version is in `Hello`. A peer that offers some is accepted without one, as RFC 6455 has it. A browser then closes the connection, so a page must not ask for any.
- **Give a message in pieces**, as HTTP gives a body. It would save a copy, but the gateway can only read whole ones.
- **Look at text while it comes** and close at its first wrong byte. The standard does not say when. Here it is looked at once, when it is complete.
- **Server-Sent Events and requests.** Simpler, but the client would need a second connection for what it sends.

## Measured

`cargo run --release -p duydas-net --example websocket`, on the development machine (i5-11400H), three runs on Windows 11 and six in a Linux container (Docker Desktop):

| | Windows 11 | Linux |
|---|---|---|
| Read and answered without sockets, 256 bytes | 73–75 ns | 40–52 ns |
| The same, 64 KiB | 4 µs, or 20 µs in two of the runs | 4 µs |
| An echo of 256 bytes, p50 | 25–26 µs | 46–48 µs |
| An echo of 256 bytes, p99 | 46–51 µs | 84–95 µs |
| 256 bytes to 1,000 peers, until the last, p50 | 14 ms | 3–4 ms |
| 256 bytes to 1,000 peers, until the last, p99 | 24–27 ms | 8–11 ms |

The last two rows are from the thread that sends the message to the last receipt. One thread on the same machine reads for all peers, and is in the figures.

The budget for a channel of 1,000 is 50 ms at p99 from the commit to the last receipt, for the whole server. These runs were made while the machine had little else to do. With other programs taking much of the processor, some took up to 102 ms on Windows, which is over that budget, and 22 ms on Linux.

## Verification

- The examples of RFC 6455 for frames and for the handshake.
- The inputs in the tests for reading are read whole, cut in two (long ones only near their start and end), and a byte at a time, and have to give the same events and answers. 20,000 inputs of one to four frames, most of them damaged, from a generator with a fixed seed, give the same result whole and in pieces.
- **Autobahn|Testsuite**, a widely used test suite for WebSocket: 301 cases (all but those for compression), directly and through nginx 1.26.3, with the example's limit of 32 MiB for a message. None fails. 294 are right, 3 only inform, and 4 are "non-strict": they are about when wrong text is refused, as above.
- Node 22, whose `WebSocket` has a browser's interface, and Python's `websockets` 15.0.1 with 200 peers at once, both directly and through nginx.
- `examples/websocket.rs` runs over the event loop, and its tests over real sockets: messages at the limit and over it, a peer that speaks but does not listen, one on a slow line, one that falls silent, and a server that stops.
- Each of 71 deliberate breakages, tried on Linux, fails a test.

Not tried: a real browser, and other proxies than nginx.

## Consequences

- The gateway has what it needs to carry its messages. TLS, storage and the Protobuf types are still missing.
- Whoever runs a connection has to keep to its order, as with HTTP: give back input that was not used, ask for the deadline after each call, send messages only while it is open, call `resumed` after letting input wait, and close when it says so.
- Not done here: the client's end (ADR 0063).
- Next: TLS.
