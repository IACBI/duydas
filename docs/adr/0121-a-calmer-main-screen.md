# 0121. A calmer main screen

- Status: Accepted
- Date: 2026-12-30

## Context

Each phase put what it needed into the side panel: the channels, a button for each page, the account, the devices for calls, notifications and the language. It got longer than the window, and the channels, which are used all the time, were lost among what is chosen once. In the conversation each message was a box of its own with two or three buttons in it, so most of what was on the screen was the same words again and again.

## Decision

**The side panel is for going somewhere.** It has the channels, the pages about the server, the call that the user is in, and at its lower end the user's name and the settings. It has a background of its own, `Theme::panel`. What is open now has a fill and a bar in the accent. The accent is not a large area any more, so the one that is left on the screen is the button that sends.

**The settings are a page,** in place of the messages like the others: calls, general, and the account with the password, two-step sign-in and signing out. They can be opened without a connection too. Closing the pages for the password and the two steps leads back to the settings, where they were opened. What the server answers later is told there as well, except that a code was wrong for a second step whose setup was left: nothing was turned on, and the next setup has another key.

**Messages have no boxes.** Those that one person writes one after the other, each less than five minutes after the last, stand below one name and one time. An answer always has its name, as do the first message of a day and the first one that is here.

**The buttons on a message are seen when someone turns to it:** while the pointer is anywhere in its row, or the keyboard is on it or on something in it. The row has a fill then. They keep their room, so nothing moves. This is for what can be done with any message. What belongs to one alone is always seen: the button that saves a file, and the one that leads to what is answered.

**What has the keyboard stays in view.** If something comes above it, such as the settings for calls once there is a connection, or if there is less room, the page scrolls to it. Enter would press it unseen otherwise. Whoever scrolls away from it is left alone. A menu that comes to be under a pointer that stands still by this is not chosen from. Keys that a button has no use for, such as Home, scroll what it is in, so that text above the first button can be read without a pointer.

**The call that the user is in takes no more than half of the smallest window,** and scrolls beyond that, whatever is wrong with it. The channels and the settings are always there.

### For screen readers

**Each row still says who wrote it and when,** also where neither is on the screen: `Text::unseen` takes no room and is not drawn, but names the row. The buttons on a message are in the tree all the time, whether they are seen or not.

## Alternatives

- **A window for the settings.** The toolkit has one window, and a second one would have to be found by keyboard and screen reader first.
- **Buttons that float above the message,** as other chat apps have them. They need no room beside the text, but hide part of the message above.
- **The name on every message,** without the boxes. Simpler, but in a quick exchange half of all lines are names.

## Limits

- **A screen reader** is not told which page is open at the button beside it, only by the heading of the page. It was so before.
- **On a touch screen** no pointer rests on a row, so the buttons are seen only once it is touched.
- **The time of a message below another one** is not on the screen. If someone goes on writing without a longer pause, only the time at which they began is.
- **The first of the user's own messages that wait** stands below their name if they wrote the last one, whenever that was. Once the server has it, it may get a name of its own.

## Testing

- **The toolkit:** quiet buttons by their pixels, as the pointer and the keyboard come to a row and leave it; what has the keyboard while something grows above it; text that is not seen, by its size and what it names; contrast of the new colors.
- **The interface:** which messages stand below one name, also as others come and go and at midnight; that all rows are called after their author and time; the smallest window with all that can be wrong with a call; the way back from the pages about the account, and staying signed in after all.
- **The real app** through UI Automation on Windows and AT-SPI on Linux, as a screen reader uses it. No screen reader itself was run.
