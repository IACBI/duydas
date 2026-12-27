# 0104. Reactions in the app

- Status: Accepted
- Date: 2026-12-27

## Context

The server and the client library know which emoji are under a message, how many people put each there, and whether the user did (ADR 0100). There are twelve to choose from. The app has to show them, and let people add theirs and take it back, with the mouse, the keys and a screen reader.

## Decision

**Under a message is a button for each emoji that is there, with the number of people.** A press adds the user's or takes it back. Those that are the user's have a border and a number in the accent color. The button is not filled with that color, as the yellow emoji can hardly be seen on it. What does not fit in a line goes to the next one, for which the toolkit has the new widget `wrap`.

**A button "React" on the message opens a row with all twelve**, below what is there. The keys go to the first of them, and after the choice back to "React". There is one row at a time. It closes with the choice, with another press on "React", when the message is deleted, when another channel or a page is shown, when the channel begins anew, and when the user may not write any more. Like the other buttons of a message, these are reached from it only (ADR 0093), so the way through the list is not longer. For that, whoever is at something in a row of a list now counts as being at that row, also if a click or a screen reader brought them there. Before, Tab went from the first emoji to the field for writing.

**The order is always that of the choice**, not that in which they came: the server gives them in one order, and what comes over the live connection would be in another.

**To a screen reader each is a check box**: "Thumbs up 3", on or off. An emoji is said by a name in the user's language, which does not depend on what the screen reader knows. After a press it says what was done, once the server has answered. What is under a message is also part of what the message is called, for those who read with the arrow keys. The other buttons are not, as they are the same on each message.

**What is shown is what the server says.** The number changes when the change comes over the live connection, as it does for everyone else, or when the server has answered, if that is first, and not already with the press. So nobody sees something that is not so. The answer counts because the live connection can be gone while the rest works. If it told of the change before the answer, the answer changes nothing. Until the answer is there, another press on the same emoji does nothing. Everything else can go on meanwhile, other than for the changes on the pages, which the app does one at a time.

**If it did not work, it is said why**, at the place where the app says so of other changes. On a page, it is said that it was about a reaction, so that it does not seem to be about the page. It is not tried again by itself.

**Whoever may not write in the server sees them all, and can take back their own.** That is also what the server allows. The numbers are as easy to read then as otherwise. An emoji that this version of the app does not know, as a newer server may have it, is shown but cannot be pressed.

## Limits

- **Nobody sees who put an emoji there**, as the server does not tell yet.
- **If the server cannot be reached it does not work.** Unlike a message, a reaction does not wait for the next connection.
- **If only the live connection is gone**, the user sees what they changed themselves, and what others changed once it is there again.
- **If the server gets an older backup in the very moment of a press**, the reaction can come to be under another message, which has the number now. That was so for deleting too.
- **With a slow connection the number changes late**, as nothing is shown ahead of the server.

## Testing

- The page without a thread: adding one in every language and at several sizes; joining, taking back and pressing twice; the order; an unknown emoji; someone who may not write; the choice that closes; every reason for which it can fail; the answer before and after the live connection told of it, and without that; the way through the choice with Tab; and where the keys are afterwards.
- The threads against the small server in the test: what is told for the channel that is shown, and that it is there when the user looks at another one.
- The toolkit: how `wrap` breaks lines, how a chosen button looks, what a button that is on or off tells assistive technology, and that Tab goes on in the row that a click brought the user to.
- A screen reader adds an emoji and takes it back in the real window on Windows and Linux.
