# 0080. A message says what its author is called

- Status: Accepted
- Date: 2026-12-25

## Context

A message has carried its author's number only. The app has to show a name, and no request gives one for a number.

## Decision

**`MessageCreated` and `HistoryMessage` have the author's name beside the number**, as it is when the server sends them. The server looks it up with the message, in the same query, so nothing is stored twice.

The other way was a request for the members of a channel, as other chat systems have:

- A message from someone who came a moment ago would have no name until a second answer is there, and the app would have to draw it twice.
- Whoever has left the channel is no member any more, but their messages stay.
- Without a connection, the cache would need a table of its own for names, and a rule for when it is stale.

The price is the name's length and two bytes for each message, and one lookup by primary key in the database.

**The number says who it is, the name only what they are called.** The app compares authors by number.

**The cache keeps the name with the message** (ADR 0077).

## Limits

- **No name can change today** (ADR 0072), and this does not say what happens once one can. Messages that the cache has would go on with the name they came with, and older ones that are loaded later would have the new one. So the order of the messages does not tell which name is newer. Whoever brings renaming has to decide that.
- **An older server gives no name.** It is empty then, stays so in the cache, and the app has to show something in its place.
- **Whoever may read a channel learns the names of those who wrote in it**, also of those who left before they came. That is the name people sign in with, as there is no other yet. Knowing it, one can slow down others who sign in with it by trying wrong passwords (ADR 0071). A separate name to show (ADR 0069) would end that.
- **A list of a channel's members is still missing.** It comes with roles and permissions in Phase 2.

## How it was tested

- **On PostgreSQL 15 and 19**, the author's name, and not the reader's, comes with a new message on the live connection, with one that was missed or written past the gateway, and in the history, also if the author has left.
- **In the protocol**, `MessageCreated` against bytes that were worked out by hand.
- **In the cache**, messages come back with their names after the app was closed.
- **An independent review** found that the first tests would have passed with wrong names from the server, and that this decision had a rule for telling the newer of two names that does not hold. It also looked at the plans of the queries with 100,000 users: each message costs one more lookup by primary key.
