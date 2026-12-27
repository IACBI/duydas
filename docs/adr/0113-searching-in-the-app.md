# 0113. Searching in the app

- Status: Accepted
- Date: 2026-12-28

## Context

The server finds messages by their words (ADR 0112). The app needs a place to type them, a list of what was found, and a way to see what was said around one of these. All of it has to work with the mouse, the keys and a screen reader.

What was found can be years old. The list of a channel has its last messages and what the user scrolled back to, without gaps (ADR 0077). A message from far back does not fit into it without all that came after.

## Decision

**The search is a page of its own,** as the other pages are (ADR 0089). Its button is the first one below the channels. The page has a field, a button, and a check box that keeps the search to the channel that is shown. Nothing is sent before the user presses Enter or the button. Looking after each letter would tell the server what the user only began to type, and use up the searches that it allows.

**The app checks the text with the same rules as the server,** from `duydas_core::search`. So it says at once if there is no word in it or if it is too long.

**Each message that was found is a row** with its author, its channel, its time and its beginning, the newest first. Above them it says what was looked for and where, as the field can have other words by then. A button below the list brings older ones. The search stays when the user goes to other pages and channels and comes back.

**"Show" opens the message among those around it,** on a page of its own: at most 25 before it and 25 after it, without a gap. The app asks for more if the server says less at once, as it does of long messages. The one that was looked for has a border and says so in words. One button leads back to the list, where that message is in view again and has the keys, and another opens the channel. If the channel has that message at hand, or it is among the first that come into an empty channel, it is shown there. Otherwise the channel begins at its end, as always: once there is something to read, the view does not jump by itself.

**What the user may not see any more goes away.** If a message is deleted, or the user is not in a channel any more, it is taken from the list and from the page around it, and also from an answer that was on its way then. All that was found is forgotten if the server is set back to an older backup, as the numbers are of other messages, and after so long without a connection that the server does not say any more what was deleted. The page says then that the search is out of date. The app does not search again by itself, as this can come for each channel at once and the server allows only so many searches.

**The keys stay where the user is.** An answer takes them from nowhere. If what has them goes away, the list takes them, and if that is not there, the field does, for which the toolkit has something new (`catch_focus` of `VirtualList` and `TextEditor`). A list does nothing on Enter, so a second press on the button for older messages is harmless when that button is gone. In the field it looks for the same once more, while a button could close the page.

**What people look for is in no log and in no file.** It goes in the body of the request, it is not in debug output, and the app forgets it with the session.

**The client checks the answer:** each message is of the channel that was asked for, none is there twice, and the place to go on from is further back than the last. Otherwise a server could have the app go round in circles.

**A screen reader hears how many were found,** whether there are more, and how many came with a press on the button for older ones. Each row is said as a whole, and its button says which message it shows.

## Alternatives

- **Results while typing.** See above. It would also move the list under the hands of whoever uses a screen reader.
- **Loading the channel back to the message.** With years between, that is thousands of messages to see one.
- **A list with gaps.** The channel would have one more state that everything else has to know: what is unread, what a reply answers, what comes over the live connection.
- **A shortcut such as Ctrl+F.** The app has none yet. They are to be decided together.

## Limits

- **The words are not marked** in what was found.
- **Around a message, there are no buttons** to answer or react, and no pictures, only the names of files. Whoever wants that opens the channel.
- **If more than 100 reactions and deletions come right after a message,** the page around it does not have the messages after those.
- **A server that cannot search yet** answers as if the user were not allowed to. The app says that it may be too old.
- **It does not work without the server,** also not for messages that the app has.

## Testing

- The page without a thread: an empty and a too long text, all channels and one, more pages, nothing found, failures and trying again, an answer to a search that is not wanted any more, messages and channels that go away before and after an answer, other logs, a long time without a connection, the way back to each part of the list, what a screen reader hears, where the keys are, and every language at several sizes.
- The threads against the small server in the test: three pages of a search, and the messages around one at the beginning, in the middle and at the end, with other numbers in between and with a server that says little at once.
- The client: pages that do not go back, and messages that are twice there, of another channel, or without a number.
- The toolkit: what goes away gives the keys to the field, and to the list first if there is one.
- A screen reader looks for a message, shows it among the others and goes back, in the real window on Windows and Linux.
