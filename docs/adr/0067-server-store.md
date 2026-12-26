# 0067. The server's store: a log for each channel, and messages written once

- Status: Accepted
- Date: 2026-12-22

## Context

ADR 0005 wants each message and its entry in the event log in one transaction, numbered within each channel. ADR 0066 has settled what clients can rely on: a channel's events have no gaps, a message is written once for each user and `send_id`, and one that is written is not refused when it is sent again. The PostgreSQL client, the pool and the migrations are there (ADR 0064, ADR 0065). Now the first tables are needed, and what the server does with them.

## Decision

`duydas_server::store` has the tables and a function for each thing the server does with them. A function takes a connection, which a job of the pool has, and does its thing as a whole or not at all. Only this module and `duydas_server::account` (ADR 0069) write SQL.

### The tables

| | |
|---|---|
| `users` | An id and when it was made. ADR 0069 adds the name and the password |
| `channels` | The id, the name, when it was made, and the number of the last event |
| `channel_members` | Who may read in a channel, and write there if a role lets them (ADR 0086) |
| `events` | The log: channel, number and kind |
| `messages` | Under the number of the event that made it: the author, the `send_id`, the time and the content |

**The log does not repeat the content.** It says that there is a message, and the reader joins the two. When messages can be deleted, the text is gone from one place and not still in another. An event whose message is gone goes out without a kind, as one that the client does not know, so that it does not keep the client from the events after it.

### Writing a message

1. If the author has a message with this `send_id`, that one is the answer, whatever else has changed since. Nothing is written.
2. The content is looked at: not empty, not too long, and without U+0000, which PostgreSQL cannot store. This comes after step 1, so that a lower limit does not refuse what is written already.
3. The author's row in `channel_members` is read and locked. If there is none, or if no role of the author lets them write (ADR 0086), the message may have been written and the author taken out in between, so step 1 is done once more. If that finds nothing either, the answer is "not allowed".
4. One statement raises the number of the channel's last event, and writes the event and the message with it.
5. Commit.

**There are no gaps, and nobody sees one.** Step 4 locks the channel's row until the commit. So the next number is given out when this one is there for all to see, and is given out again if this one fails. A PostgreSQL sequence would be faster, and would do neither.

**Two at once with the same `send_id`**, as after a lost connection: the second waits for the first, at the author's row, or at a unique index if they name different channels. If the first one commits, the second undoes its own work and finds the message in step 1.

**Whoever is taken out of a channel writes nothing more there** once `remove_member` has returned, until they are added again. The lock in step 3 makes the removal wait for a message that is being written, or the message for the removal. The lock is one that only one connection can have. With one that several can share, someone who wrote from four connections without a pause could not be taken out at all: one of the four always had it.

**If the connection breaks during the commit, nobody knows whether the message is written** (ADR 0064). The client sends it again with the same `send_id`, and step 1 tells.

**The time is the database's clock at the moment of writing**, after the wait for the lock. So the times in a channel go the same way as the numbers, unless the clock is set back.

### Reading

Events are read forward from a number, and the history backward, at most 200 at once. Both look for the reader's membership in the same statement, so there is no moment between the question and the reading. This is the check within the statement or transaction that ADR 0012 asks for. A channel that is not there and one that the reader is not in give the same answer.

**The database is made to read only what is asked for.** The first statements gave the right answers, but read a whole channel for 50 events, always or as long as the database knew nothing about its tables, as after a restored backup. Now the page of events ends at a number, as there are no gaps, and each message is looked up by itself. For the history, where there will be gaps, the statement hides the limit from the planner, which then follows the index. A test counts what the database reads: 200 entries of the log with their messages, or 200 messages, out of 30,000, with and without statistics, and with both ways in which PostgreSQL plans a prepared statement.

An event of a kind that this version of the server does not know, because a newer one wrote it, goes out without a kind, as clients expect it (ADR 0066).

## Limits

- **One channel takes one message at a time**, each with a commit to the disk. How many that makes depends on the disk; the example `store` measures it. More would need several messages in one commit.
- **A busy channel can hold up the others.** Whoever waits for it has a connection of the pool, of which there are 16. If all of them wait, everyone does, until the wait ends with an error after 10 s. The gateway lets only a few messages into the pool at a time (ADR 0070).
- **A `send_id` is kept as long as its message.** If a message is deleted one day, something has to remember the `send_id`, or a client that sends it again brings it back.
- **A client that is ahead of the log gets no events**, like one that has them all. The gateway tells them apart with `channels`, which gives the last number of each.
- **An empty page of events means that these numbers are empty**, which is the end of the log only while it has no gaps. If old events are cut off one day, a client from before the cut has to get a `Resync`.
- **Who may add or remove a member is not decided here.** Only the operator does it so far.

## How it was tested

- 15 tests against PostgreSQL 15 and 19, each in a database of its own. They are part of the CI step that runs those of the client (ADR 0064). Among them: six connections that send the same message at once to two channels, two readers that follow six writers and must not see a gap, a member who is taken out while writing from eight connections, and a connection that is ended while it waits for the lock.
- 35 deliberate breakages of the store and its tables were tried. The tests missed three at first (the order of events, and two edges of a page) and catch all of them now.
- An independent review found the member who could not be taken out, and that events could still be read as a whole channel.

## Consequences

- The gateway can answer `Hello` and `SendMessage` with these functions, and the part of the server for HTTPS the question for history.
- Until the first release the first migration may still change. A database that was made before such a change is refused then (ADR 0065) and has to be made anew. From the release on only new ones are added.
