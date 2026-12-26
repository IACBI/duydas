# 0091. Deleting messages: the text goes, the number stays

- Status: Accepted
- Date: 2026-12-26

## Context

Whoever wrote something by mistake has to be able to take it back, and someone has to be able to remove what does not belong in a channel. A message is in many places: in the database, in the caches of everyone who read it, and on their screens. The log of a channel has no gaps (ADR 0067), and clients rely on that. And a `send_id` keeps a message from being written twice after a lost answer. If it went with the message, the author's app could bring a deleted message back.

## Decision

`DELETE /v1/channels/{id}/messages/{sequence}` deletes a message and answers 204, also when it is deleted already.

**Everyone can delete their own messages** in the channels that they are in, also if no role lets them write any more. **For those of others one needs `manage-messages`, and has to be above the author**, in the sense of ADR 0088. So two moderators who may do the same cannot delete each other's messages, and nobody else can delete those of an administrator. Whoever is not in the channel is told that there is no such message.

**The text is overwritten, and the row stays**, with its number, its author, its `send_id`, and who deleted it and when. A message that is sent again after a lost answer finds its row and is not written anew.

**Deleting is an event of its own** in the log of the channel, `MessageDeleted`, which names the message. So whoever is connected hears of it at once, and whoever was away hears of it when they come back, like of everything else. The event that once made the message becomes a `MessageDeleted` that names itself. Whoever reads that far only after the deletion never gets the text.

**What makes a message a deleted one is that it has no text**, not that it has a time of deletion. The two always go together, which the database checks. But the statements ask for the text, because PostgreSQL assumes that hardly any value of a column that it knows nothing about yet is `NULL`. When they asked for the time, it read a whole channel for one page after a restored backup. The test that counts what is read found that.

**The channel is locked before the message**, as when one is written. An app that sends a message once more has the channel and waits for the message. The other way round, the two would wait for each other.

**The client's cache drops the message in memory and on the disk.** An older page that was asked for before the deletion may still have the message, and must not bring it back, neither into the cache nor on the screen. So the cache remembers the number of a deleted message that it does not have, until the next page is there. A page that is asked for after that does not have the message.

## Limits

- **The text is not gone from everywhere at once.** In the database it stays in the dead version of the row until PostgreSQL cleans up, in its write-ahead log until that is reused, and in backups for as long as those are kept. In an app's cache it stays in the encrypted file until that is written anew. The app does not show it.
- **Nobody can take back what others have read**, copied or photographed.
- **An older app keeps showing the message** until it is updated. It does not know this event and goes on with the next one, as ADR 0066 has it. An app of another version loads the channel anew, because each cache in which something was left out or deleted says by which version. So a channel in which something was deleted is loaded anew after each update. Two builds with the same version number do not notice this, which matters only to those who build the app themselves.
- **Two administrators cannot delete each other's messages.** The operator can take the role from one of them first.
- **A restored backup brings deleted messages back**, for everyone, as the apps load everything anew then (ADR 0083). Whoever restores one has to delete again what was deleted since.
- **The app has no button for it yet.** It follows what others delete.
- **Nobody is told who deleted a message.** The server keeps it, and administrators can read who deleted a message of someone else (ADR 0092).
- **Many deleted messages in a row are read over** by the server when it looks for a page of older ones.

## Alternatives considered

- **Deleting the row.** Then something else has to remember the `send_id`, and that is what the row does already.
- **Leaving a line that says that a message was deleted.** That shows everyone that there was something, also when someone only corrected a slip. It could be added later, as the event says all that is needed.
- **Only a time in which one's own messages can be deleted.** What someone wrote stays theirs, and a limit helps nobody who finds a mistake a day later.

## How it was tested

- The simulation of the gateway (ADR 0070) now also deletes messages, some of them with a lost answer to the commit. Everyone ends up with the same messages, and no text reaches anyone after they were told that it is gone.
- Tests against PostgreSQL 15 and 19 cover who may delete what, someone who is not in the channel any more, four who delete the same messages at once while others are written, a message that is sent again after it was deleted or while it is being deleted, and a deletion whose connection breaks at the commit.
- The random steps of the cache's test delete messages too, and restart in between. They also hand it older pages that the server read before a deletion.
- The app's tests show that it hears of a deletion, also of one while it was away, that the message then leaves the screen, with the heading of its day if nothing else is left of that day, and that a late page does not bring it back.
- An independent review found the late page on the screen, the two that waited for each other, and most of what is said above about versions and backups.
