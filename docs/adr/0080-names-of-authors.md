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

**The number says who it is, the name only what they are called.** The app compares authors by number. If two messages of one author have different names, that of the later message is the newer one. Today no name can change (ADR 0072), but a cache may outlive that.

**The cache keeps the name with the message** (ADR 0077).

## Limits

- **An older server or cache gives no name.** It is empty then, and the app has to show something in its place.
- **Whoever may read a channel learns the names of those who wrote in it**, also of those who have left. They would have seen them there before.
- **A list of a channel's members is still missing.** It comes with roles and permissions in Phase 2.

## How it was tested

- **On PostgreSQL 15 and 19**, the name comes with a new message, with one that is sent again, in the events and in the history.
- **In the protocol**, against bytes that were worked out by hand.
- **In the cache**, messages come back with their names after the app was closed.
