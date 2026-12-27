# 0098. Replies: a message says which one it answers

- Status: Accepted
- Date: 2026-12-27

## Context

In a channel where several people write at once, nobody can tell what a "yes" belongs to. A message should be able to point to an earlier one of the same channel. That one may be deleted later (ADR 0091), or be so old that the reader's app does not have it.

## Decision

`SendMessage`, `MessageCreated` and `HistoryMessage` have a field `reply_to`: the sequence of the message in the same channel that this one answers, or 0. No message has the number 0.

**Only the number goes along, not the text.** With a copy of the text in each reply, a message that its author deletes would still be in every answer to it. An app that has the message shows it from its own cache. One that does not have it can ask for the page of one message before `reply_to + 1`. If that gives an earlier message, or none, the one that was meant is deleted. So this needs no new request.

**The server looks whether there is such a message**, after it looked whether the author may write there, so nobody learns anything about a channel that they are not in. If there never was one with this number in this channel, the answer is `INVALID`, and the app keeps the message as one that was refused. This is also the answer for the number of an entry in the log that is no message, such as a deletion.

**A deleted message can be answered.** The author may have written the reply before they heard of the deletion, and a reply that is lost for that would be the greater harm. The row of a deleted message stays, so the number still leads somewhere, and the app shows that the message is gone.

**A deleted message does not say any more what it answered.** This goes with the text, as it is part of what the author took back.

**The database checks it too.** `reply_to` has to be smaller than the message's own number, a deleted message cannot have one, and a foreign key wants the message to be there. Rows of messages never go, so the key keeps nothing from being deleted.

**The client takes no message that answers itself or a later one**, neither as an event nor in a page of the history. No server sends one, and whoever followed it would go in a circle.

**A message that waits to be sent keeps it**, in memory and in the encrypted file on the device (ADR 0076, 0077). If it was sent before and the answer was lost, what the server wrote the first time counts, as for the text.

**After a backup was restored, it forgets the number.** The logs are others then (ADR 0083), and the number may belong to another message or to none. It is better that a message answers nothing than that it answers the wrong one. So the client takes the number out of all that waits before it sends any of it, and on the device together with the new name of the logs, in case the app ends right then. The app says with each reply which logs the number is from, for one that is written in that very moment. If the server gave its logs another name without need, such as after `pg_upgrade`, those messages lose the number too.

## Limits

- **An app from before this shows a reply like any other message.** It keeps it in its cache without the number, so it stays like that after an update until the channel is loaded anew.
- **A server from before this takes the message and drops the number**, as unknown fields are skipped (ADR 0066). The operator should update the server first. There are no releases yet, so this concerns only those who build both themselves.
- **A dump of the rows alone, made with `pg_dump --data-only --inserts`, may not go back in**, as a reply can come before the message that it answers. One that has the tables too, as the guide makes it, or that uses `COPY`, does.
- **There are no threads.** A reply is a message of the channel, at its place in time.
- **Nobody is told that they were answered.** That comes with the notifications.

## How it was tested

- **Against PostgreSQL 15 and 19**: replies in events and in the history, to messages of others, to deleted ones, and to numbers that are the message itself, one to come, of another channel, or none at all. The same message once more with another number. What the database refuses by itself.
- **Through the gateway and over HTTPS**, with a connection that is there and one that comes later.
- **In the client library**: a reply that waits is still one after the app ended, and the cache gives back what it got. When the server has other logs, the text goes out without the number.
