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
- **Failure and end.** A connection that failed is both readable and writable, whichever of the two was asked for, so that the next read or write gives the error. One whose peer stopped sending is readable, and reads nothing once the rest is read. A caller that waits only to write is not woken by that.
- **Waiting for nothing.** Such a socket is not reported at all, not even when it fails: that comes once it waits again. So a server can stop reading from a client that sends too much, and a connection that ends meanwhile does not keep it awake.
- **UDP.** A refused datagram makes its socket readable, and receiving gives the error. It is about that datagram, and no reason to close the socket.

### Readiness on Windows

Completions would need an interface of their own, with buffers the kernel holds. Either the server would be written twice, or epoll and kqueue would be made to look like completions. With buffers in the kernel's hands, a safe interface cannot borrow them from the caller either: it has to take each over until the kernel is done, or copy. An empty read can wait for input without a buffer, on Windows 10 too, but accepting and writing would still need completions.

Socket notifications avoid all that, and are documented, unlike the AFD driver's interface that other event loops use for readiness. The systems differ in two things, which the poller hides:

- **The end of what the peer sends is not input on Windows.** It comes only to who asks for hang-ups, so reading asks for both.
- **epoll reports failures of every socket it has**, asked or not. One that waits for nothing is taken out of it until it waits again. On Windows it is registered but disabled, and on macOS it has no filter.

The price is the version: on Windows 10, `Poller::new` gives `Unsupported`. The function is loaded at run time, so the desktop app, which shares the crate and does not use the poller there but a waiter of its own (ADR 0073), still starts there. Only a server hosted on Windows needs Windows 11 or Server 2022.

### What is left to the caller

- **Sockets are non-blocking**, and an event may be out of date: reading may still give `WouldBlock`.
- **Keys are not used again.** An event that was found before its socket was removed may still come, so a key that is used again could take it for the new socket's.
- **Clones.** Of a socket that was cloned, only one is added, and it is removed before it is dropped: on Linux and Windows the registration lives as long as any clone does.
- **Shutting down.** That the program itself shut a connection down is not an event on Windows.
- **Time.** A wait takes a timeout. Timers belong to the event loop that the server will build on this.

## Alternatives

- **`poll` and `WSAPoll`.** Simple, and on every version, but each wait passes the whole list of sockets: the cost of every wait grows with the idle connections.
- **Edge-triggered.** Fewer system calls for a socket that is always busy, but a caller that leaves something unread hangs that connection, with nothing to show why.
- **io_uring.** Mainly completions, on Linux only, and blocked by Docker's default seccomp profile.

## Measured

`cargo run --release -p duydas-sys --example poll` opens 10,000 idle connections to itself, or as many as its argument says (`-- 0` for none). It then times 20,000 echoes of 64 bytes over one more, and 1,000 wakes from another thread. On Linux and macOS the limit on open files has to be above 20,000. On the development machine, Windows 11 and a Linux container (Docker Desktop), five runs each:

| | Idle | Echo p50 | Echo p99 | Wake p50 | Wake p99 |
|---|---|---|---|---|---|
| Windows 11 | 0 | 25–26 µs | 51–61 µs | 10 µs | 36–46 µs |
| | 10,000 | 25–26 µs | 49–53 µs | 9–11 µs | 25–45 µs |
| Linux | 0 | 48–51 µs | 94–102 µs | 28–30 µs | 58–65 µs |
| | 10,000 | 48–50 µs | 87–97 µs | 26–29 µs | 56–68 µs |

Idle connections add no latency that shows. Adding one takes about 1 µs. The echoes took one wait each, and none found nothing to read.

## Consequences

- The server can be written once, over one interface, for the three systems.
- Hosting the server on Windows needs Windows 11 or Server 2022.
- The tests run on all three systems in CI. They hold the systems to the same behaviour: half-closed and reset connections, refused datagrams, changed interests, removed sockets, more events than there is room for, and wakes from several threads.
- Not measured: macOS, memory for each connection, and several threads that wait on one poller, which nothing needs yet.
- Next: the server's event loop with its timers, then HTTP/1.1, WebSocket, TLS and storage, each with its ADR.
