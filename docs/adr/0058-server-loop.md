# 0058. The server's event loop: one thread, readiness and bounded queues

- Status: Accepted
- Date: 2026-12-20

## Context

The server needs something between waiting on sockets (ADR 0057) and HTTP: accepting connections, reading and writing them, keeping their time, and bringing in what other threads have done. tokio would have been that (ADR 0005).

The connections come from anywhere, so the loop has to hold when a peer is slow, silent, floods it, or goes away at a bad moment. `docs/performance.md` asks for 10,000 idle connections, and ADR 0005 for slow receivers that hold up nobody.

## Decision

A new crate, `duydas-net`, without `unsafe`. HTTP/1.1, WebSocket and TLS will join it, as the client needs its side of them too. `duydas_net::server::Server` runs a `Service`, which says what the connections are about.

- **One thread, and calls instead of `async`.** The loop calls the service when a connection has input, when its time has come, and when another thread has a message. The service answers through a `Link`, and never blocks. An executor, with its wakers, pins and tasks, would be much more code to get right. A handler that only takes bytes in and gives bytes out is also how `duydas-voice` does its protocols, and can be tested without sockets.
- **What takes long goes to other threads**: the database, hashing passwords. They answer through a `Handle`, which puts a message in a queue and wakes the loop. Nothing limits that queue, so whoever sends has to have a limit of its own.
- **Input is what there is.** The service says how much of it it used, and the rest comes again in front of what comes next. So a parser needs no buffer of its own. A message that reaches the limit (64 KiB by default) ends the connection.
- **Output waits up to a limit** (1 MiB by default), and what does not fit, even after the system was offered what waits, is refused whole. The service then decides: a gateway holds back the connection's events and reads them from the log later (ADR 0070), and a download goes on when `room` is called. It can also ask to hear once that the system took everything (`sent`, since ADR 0071).
- **Pausing** stops reading, so that a peer that sends requests faster than they are answered has to wait, and TCP slows it down.
- **A turn is fair.** Each connection gets one read of up to 64 KiB, and one call for what it waits for. One that has more to do waits for the next turn. At most 64 connections are accepted from each listener, and 1,024 messages taken.
- **Names are not used again**, so a late answer from another thread cannot reach a connection that came after.

### Peers that do not play along

- **One that takes nothing** of what waits for it for 30 s is dropped. It has to take some, not all, so a slow download goes on. Output is written in pieces of 64 KiB for that. Windows takes a write of any size whole, and then nothing until the peer has all of it, so one large write would have made a slow peer look like a stuck one. Linux says that there is room only once a third of its buffer is free, so before the loop drops a peer it tries once more to write.
- **Closing takes the time it needs, up to a limit.** What waits is still written, under the same rule, but for 5 minutes at most, as the service no longer watches the connection.
- **Then it lingers.** The loop shuts its side down and throws away what still comes, until the peer closes too, for 10 s at most. Closing a socket with something unread resets the connection, and the peer may lose the end of what it was sent.
- **Too many connections** (16,384 by default) wait in the system's queue. The listener is not waited on until there is room. The same goes for 100 ms after the system refused to accept, most often for want of file descriptors. The listener would otherwise be ready all the time, and keep the loop awake.
- **A silent one** is the service's to judge: it sets a timer.

### Timers

A sorted set of times, with at most two for each connection: the service's, and the loop's against a stuck peer. Each is taken out when it changes, so nothing stale is left, however often a connection moves its own. A timer wheel would be faster with far more of them, and coarser.

### Stopping

The server accepts nothing more and tells the service of every connection, which closes it unless the service says otherwise. `run` returns when all are closed, or after 10 s, whatever still waits.

## Alternatives

- **A thread for each connection.** Simple code, but 10,000 stacks, and as many threads to wake for a message to a large channel.
- **Several loops.** One for each processor would carry more. A channel's members would then be spread over them, and each message would cross threads. One loop is enough until a measurement says otherwise.

## Measured

`cargo run --release -p duydas-net --example server` opens idle connections to itself, each with a timer, then times 20,000 echoes of 64 bytes over one more, and 200 messages of 256 bytes to 1,000 of the connections. The figures are from the development machine (i5-11400H), which was in use at the time: the median of the runs, and their range. There were three runs of each, and four on Linux with idle connections. Linux is a container (Docker Desktop, 8 processors).

| | Idle | Echo p50 | Echo p99 | Last of 1,000 p50 | Last of 1,000 p99 |
|---|---|---|---|---|---|
| Windows 11 | 0 | 38 µs (25–38) | 84 µs (71–108) | | |
| | 10,000 | 57 µs (38–62) | 121 µs (116–122) | 24 ms (23–35) | 41 ms (38–142) |
| Linux | 0 | 65 µs (63–71) | 134 µs (130–147) | | |
| | 10,000 | 64 µs (58–78) | 128 µs (116–253) | 5 ms (5–6) | 13 ms (12–15) |

On Linux, 10,000 idle connections add nothing to an echo that could be told from the noise. On Windows they add about 20 µs at the median. Held to two processors, as in the budget, Linux gave about the same: the last of 1,000 within 13 to 14 ms at p99. An idle connection takes 0.33 to 0.35 KiB of the process's memory there. What the system keeps for it is not in that.

The budget for a channel of 1,000 is 50 ms at p99 from the commit to the last receipt, and TLS and WebSocket have to fit in it too. On Linux the loop takes a quarter of that. On Windows it takes most of it, and in one run it took more. At the median that is about 24 µs for each member, most of it probably the system's `send` over the loopback interface. The client that reads them all runs on the same machine, and is in these figures.

When the machine was busier, the same program took up to 62 ms on Linux and 78 ms on Windows, so these figures compare versions only when they are run in turns.

## Verification

The tests run the server over real sockets. CI runs them on Windows, Linux and macOS:

- messages that come in pieces, several at once, and longer than allowed;
- output at the limit and one byte past it, and 5 MB through a queue of 100 KB;
- a peer that takes nothing, one that takes little by little for longer than it may stall, and one that floods;
- a peer that stops sending and still gets everything, also while it goes on sending what nobody reads;
- a connection that always has more to do, which gets one call a turn, and input that the service puts off, before the end and beyond the limit;
- half a message for a service that always wants to go on, which is not offered the same again until more comes;
- a slow peer that gets everything before its connection closes, and one that takes too long for it;
- timers, pauses, messages from other threads, the limit on connections, and stopping;
- and that the loop sleeps when there is nothing it can do: with a connection that is paused, half closed, stuck or closing, and more waiting than it may accept.

All of 47 deliberate breakages fail a test, some of them by hanging one. 46 were tried on Linux, and the size of a write on Windows, where it matters. Windows taking a write whole was found by the test of the slow peer, and Linux keeping quiet about its room was seen in another.

Not tested: the rest after the system refuses to accept, or to wait on a listener.

## Consequences

- The server's protocols can be written as code that takes bytes and gives bytes.
- A service that blocks or is slow holds up every connection, and one that panics ends the server.
- A connection that is paused, or half closed with nothing to send, is not waited on (ADR 0057). If its peer goes away then, only a timer finds out.
- The limits are for each connection. 16,384 peers that all let 1 MiB wait would take 16 GiB, so a server on a small machine sets them lower.
- Not measured: the memory the system keeps for each connection, macOS, and many connections that are busy at once.
- Next: HTTP/1.1, then WebSocket, TLS and storage, each with its ADR.
