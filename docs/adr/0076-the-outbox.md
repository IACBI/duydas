# 0076. The outbox: a message is written once, whatever breaks

- Status: Accepted
- Date: 2026-12-24

## Context

The live connection (ADR 0075) tells what others write. What is missing is the way for the user's own messages. If the connection breaks after one was sent, nobody knows whether the server has it. Sending it again must not write it twice, and leaving it must not lose it.

The server has its half already (ADR 0070): for each user and `send_id` it writes one message, however often it comes, and answers with that one.

## Decision

`duydas_client::outbox::Outbox` has the messages that the server does not have yet. The app adds one from any thread, and `Gateway::run` sends it at once if there is a connection.

- **Each message has a `send_id` of 16 random bytes from the moment it is written.** It keeps that until the server says that it is written, however often it is sent.
- **A message leaves the outbox when the server answers it, or when it comes back as an event** with this user as its author, in its own channel. Anyone in the channel sees its `send_id` then, so the number alone proves nothing.
- **Each channel has one message on its way.** The next one goes after the answer. The server writes those of one connection in their order, but not if one fails in between or the connection changes (ADR 0070). Waiting costs one round trip for each message, which nobody notices who types them. Only after the user took out one that was on its way can there be a second. Up to 8 channels are served at once.
- **What happens after a refusal depends on what the server says:**

| Answer | What the outbox does |
| --- | --- |
| `RATE_LIMITED` | Nothing goes until the time that the server says, in any channel. That is at least 100 ms, and twice as long each time until it takes one again, up to 51 seconds. |
| `INTERNAL` | The server does not know either. The same message is sent again after 1 second, then 2, up to a minute, and what is behind it waits. |
| Anything else | It is refused. It stays in the outbox, marked with the reason, until the user has it sent again or takes it out. What is behind it goes on. |

If the server asks for more time than that, it gets it, up to an hour.

- **A message that is longer than the server takes is not sent at all.** The server says in its first frame how long that is. If the message may be written already, only the server can tell, so it is asked all the same: its limit may have been a higher one then. Nothing goes that does not fit into a frame of 64 KiB, which would end the connection each time. The outbox does not even take such a message, so the app can leave the text where it was written.
- **An answer that does not come within a minute ends the connection.** The next one asks again. That message waits longer each time, so that the other channels get their turn.
- **An answer to something that was not asked counts for nothing**, except that a message is written.

## Limits

- **The outbox is in memory.** If the app ends, what was not sent is gone, unless the app keeps it: `Outbox::messages` and `Outbox::new` are there for that. The cache on the device comes next in Phase 1.
- **A message that is taken out may be written all the same**, if it was on its way.
- **Many messages at once take their time**: after 20 in a row, the server lets 5 a second through.
- **One outbox belongs to one user on one server.** The app sees to that.

## How it was tested

- **13 tests of the outbox alone**, with a clock that the tests set: order, limits, each kind of refusal, answers that do not come or belong to nothing.
- **6 tests on a connection with a server that the tests play**: what the user writes, repeats or takes out while the connection waits, an answer that is lost twice or never comes, a message that comes back, others who use the same `send_id`, and refusals.
- **Against the real server on PostgreSQL 15 and 19.** 32 messages go to two channels, more than the server takes at once, while the connection is cut again and again. Each is written once, and in order.
