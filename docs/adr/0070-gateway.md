# 0070. The gateway: one state machine that knows what each client was sent

- Status: Accepted
- Date: 2026-12-22

## Context

The store keeps messages in a log for each channel (ADR 0067), sessions have access tokens (ADR 0069), and the frames are defined (ADR 0066). What is missing is the part that holds the clients' WebSockets: it writes what they send, and gives every event to everyone who may read it. The architecture asks for delivery that survives lost connections. The budget for a channel of 1,000 members is less than 50 ms (p99) from the commit of a message until the last one has it.

The difficulty is the order of things. The database answers on 16 connections at once, so a later event may be known before an earlier one. A client's channels are read while others write to them. The connection to the database may break during a commit, and then nobody knows whether there is a new event.

## Decision

`duydas_server::serve` has the connections, on the event loop of `duydas-net` (ADR 0058). `GET /v1/gateway` with `Authorization: Bearer` and an access token becomes a WebSocket. Behind it is one state machine, `Gateway`, that knows neither sockets nor the database. It is told what happened, and says what is to be done. All of it runs in the event loop's thread, so nothing has to be locked. The database's work is done by the pool's threads (ADR 0065), and the results come back as messages, in any order.

### Who gets what

**For each channel that a client reads, the gateway knows the last event it was sent. An event goes to a client only if it is the next one.** A client that is further back reads the log until it has caught up. Everything else follows from this rule, and no step has to be on time:

- **A new event** goes at once to all who have the one before it. It is encoded and framed once for all of them.
- **A client that comes back** says in its `Hello` where it is, and gets what it missed, 50 events at a time. If it is more than 1,000 events back, or ahead, or does not have the channel, it gets `Resync` and loads the history over HTTPS.
- **A client that does not take its output** gets no more events once 256 KiB wait for it. Once it has taken some, it goes on reading the log from where it was, or gets `Resync` if it is more than 1,000 events back by then. What was being read for it still comes on top, so up to about 2 MiB can wait for one client. Nobody else waits for it.
- **If the result of a write is not known**, the log is read, and what is found goes to everyone in the channel. The reader first waits for the lock on the channel's row, which every writer holds until its end: a commit whose connection broke can still go through later. If the read fails too, it is tried again after 5 seconds or more, with the next sign that the database answers or when a connection's timer runs out.

### What clients send

- **The messages that a channel's readers send to it are written one after the other.** The database would let only one through at a time anyway, and the others would each hold a connection meanwhile. Someone who writes to channels that they do not read, or that the gateway has not looked up yet, has a queue of their own, so that they do not hold up those who do.
- **The messages of one connection to a channel are written in the order in which they came.** As long as one of them waits, the next one waits behind it, also if the client begins or ceases to read the channel meanwhile. But if one is refused or fails, those behind it are still written, and after connecting anew a message can overtake one from before. A client that needs the order waits for each answer.
- **A user may send 20 messages at once, and then 5 a second.** That is counted for the user, not for the connection, so connecting anew does not help. At most 32 messages of a connection wait. The error says how long to wait. The 500th such message in a row ends the connection.
- **If nobody knows whether a message was written**, the client is told `INTERNAL` with a time to wait, and sends it again with the same `send_id`. It is written once.
- **At most 6 jobs that read and 6 that write** are with the database at once, and 2 that read a log for a whole channel, as these may wait for a lock. The pool has 16 connections by default, so none of them blocks the others, and two are left for the rest of the server. With a smaller pool that does not hold.

### Tokens and sessions

- **A connection lives as long as its access token.** Before that runs out, the client refreshes its tokens and sends the new one in a new frame, `Renew`. It has to be one of the same session. Otherwise the connection ends with code 4001.
- **A session has one connection.** If it connects again, the older one is closed with 4002. Most often that one is dead, and nobody has noticed yet. Which one is older is decided by when they asked, not by when the database answered.
- **If the token cannot be looked up**, the answer is 503 and not 401, so that a client does not sign out because the database is away.
- **The rest of the server tells the gateway** which sessions ended, and it closes their connections at once. It also tells it which users' channels changed. The gateway then reads the session and the channels again. Until it has, it holds back the client's events, which come from the log afterwards if they may still be read. So nothing that is written after the gateway was told reaches someone who left, however slow the database is. It reads them with each `Renew` too, in case nobody told. If that read fails, the connection is closed, as it might read something it may not. Whoever does not know whether a change went through tells it as well. What a session sent that is over, and is not being written yet, is dropped.
- **A connection that is to end gets nothing new.** For what waits already it has 10 seconds until the event loop has taken it, and 10 more until the client has. Otherwise a client that reads very slowly could stay for minutes after its session ended.

### Looked at and not taken

- **`LISTEN` and `NOTIFY`.** They would tell several server processes of new events. The server is one process, and it knows what it wrote. The events would still have to be read from the log.
- **A queue of events for each client.** Its length needs a limit, and what happens beyond that is what the log does here for all cases.
- **Reading the log for every client and every event.** It is simpler, but 1,000 reads for each message.

## Limits

- **One process.** A second one would not hear of the first one's events until something makes it read the log.
- **Looking up tokens is not limited**, neither for each address nor when a connected client sends `Renew` all the time. Someone with several connections can keep the six places for reading busy with that. Those who connect or catch up then wait longer, and so does the look at what a user may still read after a change. Events that go straight to the clients do not wait for these places. Such limits come with the part for HTTPS.
- **If another part of the server forgets to tell** that a session ended or a member left, that goes unnoticed until the client renews its access token or it runs out, 15 minutes at most.
- **TLS handshakes run in the event loop's thread** (ADR 0061), so everyone else's events wait while many clients come back at once.
- **Of more than 1,000 channels in a `Hello`**, the rest is not looked at. The client gets `Resync` for them each time it connects.
- **If the database fails while a client catches up**, that connection is closed with 1013. Clients that have everything stay connected.
- **A read that waits for a writer** can take up to 10 seconds. If two channels are locked that long, others whose log has to be read wait for them.
- **Every channel that someone read or wrote to since the server started stays in memory**, with about 100 bytes, and more if many read it at once: by calculation about 18 KiB after 1,000 readers. An event could be missed otherwise that is told while a client's channels are being read.
- **Nobody reads the log without a reason.** Events that something else writes to the database are only noticed with the next one that comes through the gateway, or when a client connects.
- **The program does not start any of this yet.** That comes with the part for HTTPS, as nobody can sign in without it.

## How fast it is

The example `gateway` connects 1,000 clients that read one channel, and sends 100 messages to it, 5 a second. Database, server and clients shared one computer that was nearly idle otherwise, and one thread read for all clients. Two runs each:

| | Windows 11 | Linux container |
|---|---|---|
| Until the last of 1,000 has the message, p50, without TLS | 24–27 ms | 12–13 ms |
| The same, p99 | 29–55 ms | 17–21 ms |
| p50, with TLS | 28–30 ms | 16 ms |
| The same, p99 | 32–38 ms | 23 ms |
| 1,000 clients connect, 20 at a time, until each has its channel, without TLS | 0.4–0.5 s | 0.3 s |
| The same with TLS | 1.9–2.8 s | 1.1–1.3 s |

These times begin when the message is sent, and the budget of 50 ms only with the commit, so they are longer than what the budget counts. **All four results on Linux are within it, and three of the four on Windows.** Each p99 is from 100 messages, so two slow ones decide it. In the run with 55 ms, one message took 162 ms until its author had the answer, which is before most of the others get it.

**On a busy computer it takes longer.** With a browser at about 15% of the processor and other work now and then, the p99 was 39–78 ms on Windows and 18–51 ms on Linux in seven runs. With 55 to 70% in use, the first version had 58–96 ms and 31–50 ms. A machine of the size in the budget, 2 processors and 4 GB, was not measured.

## How it was tested

- **A simulation** plays the server with clients that connect, send, lag, vanish and come back, members that come and go, sessions that end, a database whose answers come in any order, and commits whose result gets lost or that go through later. After each round of random steps, everyone has exactly what they may read, in order, and no counter is off, and nobody gets an event that was written after the gateway was told that they left. The tests play about 700 such games, and 48,000 more were played by hand after the last change.
- **38 tests of single cases**, such as each limit, and 14 with real sockets against PostgreSQL 15 and 19. In one of these, six clients write and read while the connections to the database are cut every 0.4 seconds, and everyone ends up with the same 150 messages. In another, the connection that writes a message is cut while someone else's transaction holds the channel. The gateway waits for that one, and passes on what it wrote. Only the simulation has commits that go through after their own connection broke.
- **An independent review** found nine problems in the first version, although its simulation of 300 games passed, and four smaller ones after they were corrected. A review of the pull request found one more: someone who had left a channel got its new events until the database had said so. Among the others: a client that sent `Renew` all the time kept reading a channel it had been taken out of; an event could stay untold if its commit was unknown while nobody read the channel; and an older connection could replace a newer one. All are corrected and have tests.
- **94 defects** were put into the code on purpose, one at a time, and the tests found 92 of them, two only after tests were added for them. One of the others makes no difference to the clients: they read from the log what the gateway then does not tell them. The last one takes away the limit of 10 seconds for output that the event loop has already, which is only tested in the event loop itself. After the last correction, four more were put into its lines, and all were found.

## Consequences

- The part for HTTPS has to send `News::ended` and `News::changed` after its commits, also after one whose result it does not know.
- To miss nothing, a client remembers the last sequence of each channel, says it in `Hello`, and loads a channel anew when it gets `Resync`.
