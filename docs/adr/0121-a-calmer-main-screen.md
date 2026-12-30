# 0121. A calmer main screen

- Status: Accepted
- Date: 2026-12-30

## Context

Each phase put what it needed into the side panel: the channels, a button for each page, the account, the devices for calls, notifications and the language. It got longer than the window, and the channels, which are used all the time, were lost among what is chosen once. In the conversation each message was a box of its own with two or three buttons in it, so most of what was on the screen was the same words again and again.

## Decision

**The side panel is for going somewhere.** It has the channels, the pages about the server, the call that the user is in, and at its lower end the user's name and the settings. It has a background of its own, `Theme::panel`. What is open now has a fill and a bar in the accent. The accent is not a large area any more, so the one that is left on the screen is the button that sends.

**The settings are a page,** in place of the messages like the others: calls, general, and the account with the password, two-step sign-in and signing out. They can be opened without a connection too. Closing the pages for the password and the two steps leads back to the settings, where they were opened. What the server answers later is told there as well.

**Messages have no boxes.** Those that one person writes one after the other, each less than five minutes after the last, stand below one name and one time. An answer always has its name, as do the first message of a day and the first one that is here.

**The buttons on a message are seen when someone turns to it:** while the pointer is anywhere in its row, or the keyboard is on it. The row has a fill then. They keep their room, so nothing moves.

### For screen readers

**Each row still says who wrote it and when,** also where neither is on the screen: `Text::unseen` takes no room and is not drawn, but names the row. The buttons on a message are in the tree all the time, whether they are seen or not.

## Alternatives

- **A window for the settings.** The toolkit has one window, and a second one would have to be found by keyboard and screen reader first.
- **Buttons that float above the message,** as other chat apps have them. They need no room beside the text, but hide part of the message above.
- **The name on every message,** without the boxes. Simpler, but in a quick exchange half of all lines are names.

## Limits

- **On a touch screen** no pointer rests on a row, so the buttons are seen only once it is touched.
- **The time of a message below another one** is not on the screen. If someone goes on writing without a longer pause, only the time at which they began is.
- **The first of the user's own messages that wait** stands below their name if they wrote the last one, whenever that was. Once the server has it, it may get a name of its own.

## Testing

- **The toolkit:** quiet buttons by their pixels, with the pointer away, below, in the row and on the button; text that is not seen, by its size and what it names; contrast of the new colors.
- **The interface:** which messages stand below one name, that all rows are called after their author, the way back from the pages about the account, and staying signed in after all.
- **The real app** with a screen reader on Windows and Linux.
