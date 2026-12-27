# 0100. Reactions: an emoji under a message

- Status: Accepted
- Date: 2026-12-27

## Context

Many answers are only a "yes" or a "thank you". An emoji under the message says that without a line of its own, and several people can say it at the same place. The app has to show for each emoji how many put it there and whether the user is one of them, also for messages that were read long ago, and at once when it changes.

This is about the server and the client library. How the app shows them is decided on its own.

## Decision

**There are twelve emoji: 👍 👎 ❤️ 😂 🎉 😮 😢 🙏 🔥 👀 ✅ ❌.** With any text, someone could put words under the messages of others. With all of Unicode's emoji, the server would need their list and would have to follow it from version to version, and each app would have to draw every one of them. More can be added to the set later. None is ever taken away, as messages may have it. A client takes others from its server too, so an app that is older than its server shows what it can draw.

**`PUT` and `DELETE /v1/channels/{id}/messages/{sequence}/reactions/{emoji}`** put one there and take it back. Both can be repeated without harm: what is so already gives the same answer and no event. This is a request over HTTPS, as for deleting a message (ADR 0091), and not something that the client says at the gateway, as there is nothing to keep in order and nothing to send again after the app ended.

**Whoever may write in the channel may react.** Someone whose right to write was taken away can still take back what they put there. There is no permission of its own for it.

**It is an event in the channel's log**, `ReactionChanged`, so nobody misses one, whether they were connected or not (ADR 0067, 0070). It has the message, the emoji, who did it, whether they have it there, and how many there are.

**The event says how it is, and not what changed.** The history has the reactions too, and a client that asks for a page while something changes gets both in an order that nobody knows. If the events said "one more", it would count some twice. As they say how many there are, the last one is always right. When the server reads an event from the log later, it says how it is by then. The events after it say the same or something newer, so in the end everyone has the same. It counts each emoji of a message once for a whole page of the log: if a thousand people put 👍 under an announcement, whoever was away gets a thousand events about it.

**The client remembers what it heard about messages that it does not have**, and puts it over the next page of the history, as that may have been read before. It does the same with deletions (ADR 0091). When it is so far behind that the server has it begin anew with a channel, or the channel goes away, it forgets this, as nobody tells it what happened in between.

**The reactions go with the message.** Deleting it deletes them, and nobody can put one there any more. The events stay, so the log has no gap, but they say that there are none.

**Two tables.** `reactions` has one row for each person, emoji and message. Its key keeps one from being there twice, and is the index for counting. `reaction_events` says what an event is about. Both are written in one transaction that holds the lock of the channel's row, as for messages and deletions. So nobody else can change the number while it is counted.

**Each user may do 20 at once and then 5 in a second**, on all devices together. That is as much as for messages, and counted on its own. Each is an event that stays, and that goes to everyone in the channel. Only the database knows whose token it is, so it is asked for the user first, then the server counts, and then the database does it. Whoever asks for what is so already does not hold up others who write to the channel, but it counts.

**On the device** the file has the reactions together with the messages. A change writes down the message's reactions as they are then.

## Limits

- **An app from before this does not show reactions.** It takes the events for some that it does not know, and goes on. After an update to another version number it loads those channels anew where it met such an event (ADR 0077). In the others, reactions that came with a page of the history stay unknown until something changes them or the channel is loaded anew. There are no releases yet, so this concerns only those who build the app themselves.
- **Nobody can see yet who reacted.** The event says who, but the history only has the number.
- **Whoever puts one there and takes it back leaves two events in the log for good**, like every message does.
- **The client remembers this for 1,000 messages at most.** So nobody can fill its memory by reacting to old ones. If there are more, it forgets those of the channel that has the most, does not take the next page that comes for it, and asks for that page once more.

## How it was tested

- **Against PostgreSQL 15 and 19**: who may and who may not, twice the same, messages that are deleted, that are just being deleted, of other channels, and that never were. Eight connections that put two emoji there and take them back at the same time: each event has the number that comes of all those before it, and the last one that of the table. How much the database reads for a page of events and for a page of messages with 29,000 reactions in the channel, and for a page of events about one message with 1,000 reactions.
- **Over HTTPS and at the gateway**: both who did it and someone else hear of it at once, and once. The limit counts for the user and not for the session, and not for others. If the connection to the database breaks during a commit that goes through later, everyone still hears of it, with the right number.
- **In the client library**: 6,000 random steps, with pages that were read before something changed, events that were missed, and the app ending between them. After each step the messages have the reactions that they should have. The file has what the memory has. Pages with an emoji twice, or with one that nobody put there, are refused.
