# 0081. Channels in the app: what is shown is a copy, and one thread has the rest

- Status: Accepted
- Date: 2026-12-25

## Context

The client can hear what is written (ADR 0075), send without losing or repeating anything (ADR 0076) and keep channels on the device (ADR 0077). The app signs in (ADR 0079), but its conversation stayed on the screen. Now it has to show what the server has. Three things happen at once there: messages come, the user writes, and older messages are asked for. The interface may wait for none of it, nor for the disk.

## Decision

**The thread that has the session has everything of it**: the cache, the messages still to be sent, and what was asked for. It does one thing after the other, whether that is a command of the user's, news from the server or an answer. So no two of them can disagree about the order. Two more threads only wait: one for the live connection, the other for answers to requests. They pass on what they get, with the number of the session it belongs to. What still comes from an earlier session is dropped.

**The interface has copies.** It gets the messages of the channel that is shown, and then only what changes: a new message, a page of older ones, or the list of its own that are not there yet. It never looks into the cache, so it never waits for a lock. It can be tested without a thread, a server or a disk.

**The app opens with what is on the device**, before the server answered, and also without a network. The rest comes when the connection is there. A channel begins at its newest messages, and older ones come, 50 at a time, as the user scrolls to them, or at once if there are too few to fill a window.

**A message is on the disk before it is shown as one that will be sent.** Below it is said that it waits. It stays at the end, after all that the server has, until the message comes back in its place. So nothing jumps once it is sent, and nothing is there twice. If the server refuses it, the reason is said next to the composer, also to a screen reader, and the user sends it again or deletes it. That goes for a channel that the user is not in any more, too, but for sending again: nothing else shows such a message. What is too long is not sent at all, and stays in the composer, once the server has said how long a message may be.

**What did not work is asked for again**, after 2 seconds, then after twice as long each time up to a minute, and at once when the connection is back. The user need not do anything. That there is no connection is said above the messages, with the reason if waiting does not help: the app or the server is too old, the server cannot show that it is the right one, or the session is in use elsewhere.

**Signing out asks first if messages are still to be sent**, as they would be deleted. If the last of them is sent while the question is there, the app goes on by itself. Signing out then deletes everything of the session from the device, and works without the server (ADR 0079). Nothing is asked for with the session any more after that, but for its end.

**If the server ends the session, the form says so.** What the device kept is deleted then too.

**Each channel has its own draft.** Choosing a channel brings the keys to the composer.

**If the user is taken out of the channel they look at, no other one takes its place.** What they are just typing would go to the wrong people. The app says what happened, and waits until they choose another. Their draft for that channel is dropped with it. One for a channel that goes while it is not on the screen stays, and is there again if the user is let in again.

**What changes while the channels are asked for counts more than the answer.** The answer may be older than what the live connection told meanwhile. So a channel that is gone does not come back with it, and if a new one is missing, the app asks once more.

## Not covered

- When a message was written is not shown. That needs the user's time zone, which comes from the system on each platform (ADR 0082).
- There is no mark for channels with something new, and nothing tells the user of it, a screen reader's user included.
- To a screen reader, all channels are buttons alike. Which one is shown it learns from the heading and from the name of the composer.
- Drafts are lost when the app ends. If the app cannot keep anything on the device, so are messages that were not sent yet.
- Only one of the refused messages is offered at a time: the oldest of the channel on the screen, or else the oldest of another, with that channel's name.
- While a request is under way, signing out waits until it is stopped. That is a moment, or seconds while the system checks the server's certificate (ADR 0079). Closing the window meanwhile leaves the user signed in.
- If the file of the cache could not be opened, signing out cannot delete it. Nobody has the key any more then, and the next session deletes it.
- Editing and deleting messages, making channels, and seeing who is in them. An administrator makes channels and lets users in (ADR 0072).

## Testing

- The screen without a thread, in every language and at three sizes: channels, drafts, each kind of refusal, older messages, no connection, and signing out with something unsent.
- The threads against a small server in the test that does what the real one does: reading 120 messages in pages, writing, refusals, a connection that breaks three times while both sides write, channels that come and go, both ways for the session to end, after which the files are gone, and a start without the server, with what was read and what was not sent.
- The real app against that server, through UI Automation on Windows and AT-SPI on Linux, as a screen reader does it: it goes from one channel to the other, writes, and signs out. The test then looks at what the server got.
- Two of the real app against the real server on PostgreSQL, on Windows: each saw what the other wrote.
- An independent review found that a channel nobody had opened yet showed only its new messages, that a slow answer could hide a new channel or bring back one that was gone, that what the user was typing went to another channel when theirs was gone, and that messages for such a channel could be neither seen nor deleted. All of it is corrected, with a test for each.
