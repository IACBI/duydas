# 0063. The client's end of HTTP and WebSocket: as strict as the server's, and without a socket

- Status: Accepted
- Date: 2026-12-22

## Context

The application will talk to its server over HTTP and a WebSocket. The server's ends exist (ADR 0059, ADR 0060), and so does TLS for both (ADR 0061, ADR 0062). What is missing is the end that asks. It will talk to Duydaş servers, but nearly always with a reverse proxy in between, and maybe a company's proxy as well, so it has to understand what other programs write.

## Decision

`duydas_net::http::client::Client` and `duydas_net::websocket::Connection::client` take bytes and give bytes, like the server's ends. Neither knows a socket or a clock. What both ends of HTTP read, they read with the same code: lines, fields, lengths and chunks. What it refuses for one it refuses for the other.

### HTTP

**One request at a time.** The next one is written once the response is complete. Pipelining is hardly used, as one slow response holds up the others. Requests that are to run side by side get connections of their own.

**A response has one way to be read, or it is an error**, and the connection closes: two lengths, a length and chunks together, or chunks in HTTP/1.0. In two points this is stricter than the standard wants a client to be: a folded line is refused, not unfolded (RFC 9112 §5.2), and a status over 599 is refused, not taken for a server's error (RFC 9110 §15). These can end a body:

| | |
|---|---|
| `HEAD`, 204, 304 | There is none, even if the fields give a length |
| `Transfer-Encoding: chunked` | The last chunk |
| `Content-Length` | The length |
| Neither | The end of the connection |

**What nobody asked for is no answer.** If more follows a response, or comes while there is no request, the connection closes. Otherwise the next request could get a response that was not meant for it. The caller has to give `receive` what came in the meantime before it writes a request. What is still on its way then cannot be told apart from the answer, by anyone: HTTP/1.1 goes by the order alone.

**The last kind of body can be cut by anyone on the way**, without a trace. TLS can say that the server itself ended it. So the caller tells `end_of_input` whether it did, and if not, the response is an error. Without TLS there is no telling, and the caller lets it count as whole.

**Interim responses** (1xx) are skipped, up to 16 for a request. A switch to another protocol is taken only if this request offered it.

**A server may answer before it has all of the request**, such as a 413 for a file that is too large. If the body is written in pieces, the rest is not sent then, and the connection closes after the response.

**Errors tell whether anything came back.** A server may close an unused connection at the very moment when a request goes out. The system then reports a reset or a failed write, which the caller passes on as `end_of_input(false)`. If nothing came back, the error is `NoResponse`: a request that does no harm if it is done twice can go out again on a new connection. After `CutOff` or `TooSlow`, the server has it for sure or may have it. This end does not repeat anything by itself, as it does not know what a request does. A connection that was not used for 60 s takes no more requests, as the server closes it after 75 s. So this happens rarely.

**Time.** A response's head may take 30 s from the end of the request, and then every 16 KiB of its body 30 s. Unless the response comes earlier, the clock does not start before the request is complete: how long sending may take is up to whoever runs the socket.

**What the caller may not write.** `Host`, `Connection`, `Upgrade` and all that frames a message are written by this end only. A method, host, target or field that would break the request apart is refused before a byte is written. A target that is not percent-encoded is refused as well, not repaired, but for the few characters that browsers send all the same (ADR 0059).

**Not there**: redirects, cookies, compression, `Expect: 100-continue`, and a proxy that is asked with `CONNECT`. All but the last are not needed for our own server. With compression, the size of what is encrypted can tell something about its content. The last may come if someone needs it.

### WebSocket

A `Connection` is now either end. The same code puts messages together, answers pings and closes. The difference is the mask.

**Every frame that a client sends is masked with a new random key** from the generator that TLS uses. RFC 6455 wants a key that nobody can foresee, so that a program that chooses the messages cannot choose what a proxy sees on the wire. If there are no random bytes, nothing is sent and the connection closes. A frame from the server that is masked is an error, as is one from a client that is not.

A server writes a message for many once (`websocket::text`). That is not possible with a mask, so a client has `send_text` and `send_binary`, which also refuse to send on a WebSocket that is not open.

**The handshake.** `Offer` makes the key and writes the request. When the server goes along, `check` looks at whether the answer belongs to this key, so that neither a cache nor a server that knows no WebSocket is taken for one. An extension or a protocol that the server chose without an offer is an error too.

**Silence.** The client pings a server that says nothing for 45 s, and gives it up 15 s later, with the same code as the server. A connection that died without a word, as when a laptop changes its network, is noticed within a minute.

### The socket

`examples/client.rs` runs both over a `TcpStream`, with TLS or without, one thread per connection. The application may take it over as it is, or run many connections on the event loop. That is decided when the application gets its network part, and nothing here depends on it.

## Limits

- **A network with a proxy that has to be asked** keeps the application out. A proxy that sits in the way by itself does not.
- **The example tries addresses one after the other**, each for up to 10 s. If a machine has IPv6 that leads nowhere, that takes long. The application has to try them side by side (RFC 8305).
- **The example sends all of a request before it reads.** A server that answers early and closes without reading the rest may reset the connection, and the response is then lost.
- **No limit for a slow server that keeps going.** 16 KiB every 30 s is enough to go on, so 1 MiB may take half an hour. A caller that cannot wait has to stop by itself.

## Alternatives

- **HTTP/2.** Requests side by side on one connection, but a much larger protocol. What is urgent goes over the WebSocket anyway.
- **A parser of its own for the client**, more lenient, as browsers have it. It would have to be tested apart, and leniency is what makes two readings possible.
- **Sending again by itself** after `NoResponse`. Only the caller knows whether a message would be posted twice.
- **A separate type for the client's WebSocket.** Nearly all of it would be there twice.

## Verification

- **Tests**: the responses in the tests for reading are read whole, cut in two at every place, and a byte at a time, and have to give the same. 20,000 responses, most of them damaged, from a generator with a fixed seed, give the same whole and in pieces. The client and the server's end talk to each other in both protocols. The example's tests do so over real sockets, without TLS and with it, on Windows and Linux. They also have servers that answer twice, close too early, or close in the middle of a request.
- **The Autobahn test suite** as the server, with the example's code as the client: of 301 cases, none failed. Four count as "non-strict", as with the server's end (ADR 0060): wrong text is refused at the end of its frame, not at the first wrong byte. The cases for compression were left out.
- **nginx 1.31**: small and large files, `HEAD`, 204, 404, chunks, bodies of 300 kB with a length and in chunks, and a 413 for a body that is too large, on two connections for ten requests.
- **Node's server**: early hints, chunks with trailers, bodies of 700 kB with a length and in chunks, on one connection for eight requests.
- **Python's server**, which speaks HTTP/1.0 and ends each response with the connection.
- **On the internet**, over TLS, with the system's trust (ADR 0062): GitHub, rust-lang.org, example.com, Cloudflare by its address, and two public WebSocket echoes. A site with a revoked certificate was refused on Windows.
- Of 87 deliberate breakages, 85 fail a test. The other two change nothing that is seen from outside: the example still sends a request on a connection that has ended, or writes on after a failure, and gets the same error. Six more passed at first, so tests were added or made stricter: for what has to begin anew with each response, a status code's middle digit, the time of an unused connection, and a response that a reset cuts.

Not tried: a company's proxy, and a connection that is lost while the machine sleeps.

## Consequences

- The application has what it needs to talk to its server over HTTP and WebSocket, with TLS or without. For servers in general, much is missing.
- A proxy or a server that breaks the rules of HTTP is refused, not guessed at.
- Next: storage for the server.
