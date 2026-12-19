# 0057. Waiting on sockets: one readiness interface over epoll, kqueue and IOCP

- Status: Accepted
- Date: 2026-12-19

## Context

Step 8 of ADR 0021 replaces tokio, axum and sqlx on the server (ADR 0005). It starts with what everything else there stands on: one thread that waits on thousands of sockets. The budget is 10,000 idle connections on 2 vCPUs and 4 GB (`docs/performance.md`), so a thread for each is not an option: idle connections have to cost next to nothing.

`std` has non-blocking sockets, and no way to wait on more than one of them. Each system has its own:

- **Linux** has epoll, and **macOS** kqueue. Both tell which sockets are ready, and the program then reads or writes.
- **Windows** has I/O completion ports, which tell which reads and writes are done. The program hands its buffers to the kernel first, and has to keep them in place until the kernel gives them back, also when it cancels. Since Windows 11 and Server 2022, sockets can also post their readiness to a port (`ProcessSocketNotifications`).

## Decision

`duydas_sys::poll::Poller`, which tells readiness, the same way on the three systems.

- **Interface.** `add` takes a `std` socket (TCP, a listener or UDP), a key and what to wait for: reading, writing, both or nothing. `modify` changes that, and `remove` ends it. `wait` gives the keys of the sockets that are ready, and whether each can be read or written. `wake` ends a wait from any other thread.
- **Level-triggered.** A socket that is ready is reported by every wait until it is not. A caller may read a part and go on with the next socket, without a list of those it left unfinished, and a forgotten event comes again. What it costs is that a caller must stop asking for what it does not want yet: to write, only when there is something to send.
- **Waking.** An eventfd on Linux, a user event on macOS, a posted packet on Windows. Wakes that come before a wait are one, so a burst of messages from other threads costs one system call.
- **Failure and end.** A socket that failed is both readable and writable, whatever was asked, so that the next read or write gives the error. One whose peer stopped sending is readable, and reads nothing. It does not wake a caller that only writes.

### Readiness on Windows

Completions would need an interface of their own, with buffers the kernel holds. Either the server would be written twice, or epoll and kqueue would be made to look like completions. With buffers in the kernel's hands, safe Rust also needs them owned by the poller and copied. And each idle connection would hold a buffer, for the read that waits.

Socket notifications avoid all that, and are documented, unlike the AFD driver's interface that other event loops use for readiness. Two things differ from epoll there, and the Windows half hides them:

- **The end of what the peer sends is not input.** It comes only to who asks for hang-ups, so reading asks for both.
- **A registration has to wait for something.** One that waits for nothing asks for a hang-up, once.

The price is the version: on Windows 10, `Poller::new` gives `Unsupported`. The function is loaded at run time, so the desktop app, which shares the crate and does not use the poller, still starts there. Only a server hosted on Windows needs Windows 11 or Server 2022.

### What is left to the caller

- **Sockets are non-blocking**, and an event may be out of date: reading may still give `WouldBlock`.
- **Keys are not used again.** An event that was found before its socket was removed may still come, so a key that is used again could take it for the new socket's.
- **Time.** A wait takes a timeout. Timers are the event loop's that the server builds on this.

## Alternatives

- **`poll` and `WSAPoll`.** Simple, and on every version, but each wait passes the whole list of sockets: the cost of every event grows with the idle connections.
- **Edge-triggered.** Fewer system calls for a socket that is always busy, but a caller that leaves something unread hangs that connection, with nothing to show why.
- **io_uring.** Completions again, on Linux only, and often turned off in containers.

## Measured

`cargo run --release -p duydas-sys --example poll` connects that many idle sockets to itself, and times 20,000 echoes of 64 bytes over one more, and 1,000 wakes from another thread. On the development machine, Windows 11 and a Linux container (Docker Desktop):

| | Idle | Echo p50 | Echo p99 | Wake p50 | Wake p99 |
|---|---|---|---|---|---|
| Windows 11 | 0 | 26 µs | 55 µs | 11 µs | 39 µs |
| | 10,000 | 26 µs | 61 µs | 10 µs | 33 µs |
| Linux | 0 | 48 µs | 92 µs | 28 µs | 66 µs |
| | 10,000 | 48 µs | 97 µs | 29 µs | 61 µs |

Idle connections cost nothing that shows. Adding one takes about 1.2 µs. No wait came back with nothing to do.

## Consequences

- The server can be written once, over one interface, for the three systems.
- Hosting the server on Windows needs Windows 11 or Server 2022. Linux, which most will use, has no such limit.
- The tests run on all three systems in CI. They hold the systems to the same behaviour: half-closed and reset connections, changed interests, removed sockets, more events than there is room for, and wakes from several threads.
- Not measured: macOS, memory for each connection, and several threads that wait on one poller, which nothing needs yet.
- Next: the server's event loop with its timers, then HTTP/1.1, WebSocket, TLS and storage, each with its ADR.
