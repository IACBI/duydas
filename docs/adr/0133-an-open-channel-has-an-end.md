# 0133. An open channel has an end

- Status: Accepted
- Date: 2027-01-02

## Context

[ADR 0132](0132-a-last-look-at-everything.md) left two limits open, and the list of messages had one more.

- The channel that the user looks at kept all messages that came. Whoever never left a busy one had an app that grew for days.
- Each key and each move of the pointer made the whole list of channels anew.
- The app asks for older messages when the start of the list is near. The list worked out where a page would end before it knew how high the rows on the way are. So the app sometimes heard of it only at the next page.

## Decision

**Once 20,000 messages came to the open channel, or 32 MiB of text, that much of it stays.** What goes is what comes from the server again when somebody scrolls there. It happens only then, and not when older messages are loaded: whoever reads far back keeps their place until so many new ones came that they are hardly reading any more. Only a new message does it, and the window hears of it just before it hears of that message. Older messages that were on their way then would end where nothing is any more, so the app asks for others in their place.

**More than 100 channels have a list that makes only those in view.** It looks the same, pixel for pixel. Tab stops once at the list, and the arrow keys go from channel to channel, as in the messages: nobody wants to press Tab a thousand times. The heading stays above the list, where a screen reader finds it as a heading. The buttons for the server are its last row, as a small window has no room for them beside it. What had the keys in the one list is not in the other, so the channel that is shown gets them and comes into view, or if the new list did not make it, that list gets them. Beside a page, an Enter at that channel would close the page. So the list changes only once the user is back at the messages of a channel, and is the old one until then.

**A list tells the app that an end is near once a layout knows where the view is.** A widget can ask for that with `LayoutCx::tell_when_drawn`, and gets `Event::Drawn` after the frame. The app hears it one frame later than before, and always at the right page. Once another row is the first, the app hears of the start again, as there may be more before it.

## Alternatives

- **Dropping messages as soon as the user is at the end.** The app would have to know where the view is, and drop them far more often, to save about 30 MB.
- **Dropping new messages while somebody reads old ones.** The list would have two ends to load at. It is worth it if the limit turns out to be too low for somebody.
- **The same list for a few channels.** Tab goes through them now, which is quicker as long as they are few.

## Consequences

- The app takes 38 to 49 MB in the channel that took 342 before, and stays there. [The numbers](../performance.md#baseline-an-open-channel-and-very-many-channels-2027-01-02).
- Somebody who leaves a channel open at an old message finds another one there after 20,000 new ones.
- When the 101st channel comes, or goes, the list of channels is at its top again.
- Rows that no layout has seen still count as high as the guess. So "near" is what is known by then, and the app hears again with the next turn of the wheel.
