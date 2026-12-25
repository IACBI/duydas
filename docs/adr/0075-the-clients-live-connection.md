# 0075. The client's live connection: one rule for events, and a new connection for every doubt

- Status: Accepted
- Date: 2026-12-24

## Context

The gateway (ADR 0070) sends each event of a channel in order, and goes on from where a client says that it is. The client has requests and a session (ADR 0073). What is missing is its end of the gateway: something that stays connected, tells the app what happens, and misses nothing when the network, the server or the token comes and goes.

## Decision

`duydas_client::gateway::Gateway` runs on a thread of the app's own until the session is over or it is stopped. It tells the app `Update`s: that it is online or offline, a message, that a channel has to be loaded anew, or that a channel is gone. The app writes messages with the next step, the outbox.

### What counts

- **For each channel, the client knows the last event that it has. An event counts only if it is the next one.** This is the gateway's own rule, seen from the other side. If another one comes, the two do not agree, and nothing of it is told to the app.
- **Whatever is in doubt ends the connection.** The next one begins with what the client has, and the server goes on from there. So there is one way to get back in step, and no second one for special cases.
- **The app hears of a `Resync` and loads the history itself,** over the session's own connection. What comes after it follows here meanwhile.
- **Kinds of events that this version does not know** are told as `Unknown`. The app has to remember them, and loads those channels anew once it is updated, as the protocol wants it. Unknown frames are skipped.

### Staying connected

- **The waits grow from 2 seconds to a minute**, and chance takes up to three quarters off each. After a server was away, its clients do not come back in the same moment. If the server says how long to wait, that is added, up to an hour. A connection that lasted 30 seconds begins the waits anew.
- **The access token is renewed on the connection**, a minute before it runs out. If the server gives no new one, that is tried again after 10 seconds or as long as it says, and the connection stays as long as the server lets it.
- **A token that the server refuses is not used again.** The clock of a computer that slept may not know that it ran out. A new one is asked for once, and if that is refused too, it counts as any other failure.
- **A server that is silent is asked** after 45 seconds, and has 15 to answer (ADR 0060). One that takes nothing for 30 seconds is left, as is one that lets more than 1 MiB of answers pile up.
- **If the session connects somewhere else twice within 5 minutes, this ends for good.** The app runs twice then, and the two would throw each other out without an end. Once may be a connection that this client had given up, and whose request reached the server late.
- **The greeting has the first 1,000 channels**, as the server looks at no more. With all of them, someone with thousands of channels would send more than the server takes, and never come back.

### Beside the session

- **Requests go over their own connection, and nothing that comes here waits for the session.** The app may hold the session's lock for as long as a request takes. So a thread of its own asks for each token, and hands it over when it is there. Only a new connection waits for that, as it needs one.
- **It has a stop of its own**, which does not wait for the session either. Signing out needs the session's connection after this one has ended.

### A change to the server

The gateway answered a token that does not hold with a bare 401. The client believes a refusal only if it is written as the server writes them, as a proxy may have made it up (ADR 0073). So it took the server for something else and never renewed the token. The gateway's refusals have the same body as those of the requests now.

## Limits

- **What the app has is not kept yet.** After a start, all channels begin with a `Resync`. The cache comes later in Phase 1.
- **The app cannot ask for a new connection at once**, such as when the network is back. The wait is a minute at most, unless the server wants a longer one.
- **After a stop, a refresh that is under way goes on.** Signing out waits for it, unless the session is stopped as well.
- **More than 1,000 channels** are not caught up with after a break. The server has the others loaded anew each time (ADR 0070).
- **How fast it is was not measured.** ADR 0070 has the server's part.

## How it was tested

- **27 tests, most of them against a server that the tests play**: order, gaps, repeated events and nonsense, tokens that run out or do not hold, a session that is over or that someone else holds, a server that is silent, floods the client, refuses or is something else, and a stop in each place.
- **Against the real server on PostgreSQL 15 and 19.** The connection is cut and the token does not hold any more, while 30 messages are written. The client gets each one once and in order. This test found the bare 401.
- **Two independent reviews** found that a renewal waited for the session and held up messages and a stop, that someone with thousands of channels could not come back, that a server could fill the client's memory with pings, that the first bytes of a frame counted as a sign of life again and again, and that a request that came late could end the connection for good. All are corrected and have tests.
