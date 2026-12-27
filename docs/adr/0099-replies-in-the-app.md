# 0099. Replies in the app

- Status: Accepted
- Date: 2026-12-27

## Context

A message can say which earlier one of its channel it answers (ADR 0098). The app has to let people choose that message, and show in few words what a message answers. The message may be far up in the list, not on this device, or deleted.

## Decision

**Each message that the server has written has a button "Reply".** It is beside the one that deletes, and like that one it is reached from its message only: with the keys, Tab goes from the message to its buttons, and the way through the list is not longer (ADR 0093). Whoever uses it is in the composer at once.

**What is being answered is above the composer**, as the author and the beginning of the text, with a button that takes it back. It belongs to the channel, like the text that is being written there: whoever looks at another channel and comes back finds both. A message that waits to be sent has no button yet, as it has no number.

**Above a reply is a line that says what it answers.** It has the author and up to 80 characters, with line breaks as spaces. Above the composer it is 40, since the messages have to keep their room in a small window. The text is not kept with the reply. It comes from the message itself, so it is gone as soon as that one is deleted.

**A button on that line goes to the message**, and the keys go with it, to the button "Reply" there. So a screen reader is at that message too. Tab goes on from there, and Shift+Tab leads to the message itself, from which the arrow keys go on. Whoever looks at another page and comes back is at the end of the list again. If someone deletes a message or a button that has the keys, the list has them, at that message or at the next one.

**If the message is older than all that are here, the line says only that, and a button has it come.** The app asks for that one message and shows its beginning in the line. It does not load all the pages between, which could be very many. It does not ask by itself either: a channel full of replies to old messages would ask the server for each of them. A reply that waits to be sent has no such button yet.

**If the message is not there although it should be, it is deleted**, and the line says so. The list has no gaps from a certain message on, which the app keeps in mind also when that message itself is deleted. So it knows this without asking.

**An answer that comes late is not shown** if the message was deleted since it was asked for, or if the server has other logs by then.

**When the server has other logs (ADR 0083), the app forgets which messages are being answered.** The numbers may belong to others then. The text that was written stays. A reply that the user sends in that very moment answers nothing.

**A message that was refused and comes back to the composer still answers the same one**, unless the user has chosen another meanwhile.

## Limits

- **An older message can be read in the line, but not gone to.** For that, the user has to scroll up until it is there.
- **What was looked up is forgotten** when the user looks at another channel.
- **What is being answered does not outlive the app**, like the text in the composer.
- **Nobody is told that they were answered.** That comes with the notifications.

## Testing

- The page without a thread: answering in every language and at several sizes; taking it back; a second channel; a draft that comes back; a message that is deleted while it is answered or quoted; an older one that is looked up, found or not; and what is quoted of a long message with line breaks.
- The threads against the small server in the test: a reply says what it answers all the way, an older message is looked up by its number, an answer from before a deletion is dropped, and after a restored backup nothing is answered by mistake.
- A screen reader answers a message in the real window on Windows and Linux, reads what the reply answers, and goes to that message.
- Two independent reviews found that a reply could say "older" instead of "deleted" when the first message of the list was deleted, that the list went to the same message again after another page, that Tab went on from the wrong message, and that a late answer could show a deleted text. They also found that a long name squeezed the button "Delete", that an old message could still be chosen in the moment in which the logs change, and that the keys were nowhere when someone else deleted what had them. All of that is corrected, with tests.
