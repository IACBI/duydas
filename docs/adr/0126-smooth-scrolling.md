# 0126. Smooth scrolling and soft colors

- Status: Accepted
- Date: 2026-12-30

## Context

A notch of the wheel moved everything by 48 px within one frame, so the eye lost its line. A button changed its color as abruptly. Frames that come by themselves exist since ADR 0123.

## Decision

**A whole notch is spread over about a dozen frames.** The first part is scrolled at once, as it answers to a hand, and each frame scrolls a part of what is left. It goes by the time that has passed, not by the number of frames, so it takes as long on a slow computer. The sum is what it was before. More notches add up, and one the other way takes the place of what is left.

**The toolkit does it once for everything that scrolls,** by sending the wheel's event in parts. Lists and pages only ask whether a part is for them.

**A notch belongs to what it was turned at.** What is left at the end of an inner list still goes to what is around it, but never to something else that comes under the pointer meanwhile, or that the pointer has moved to.

**Parts of a notch scroll at once.** They come from touchpads and fine wheels, which are smooth as they are.

**What someone does comes first.** A press stops the scrolling, so what is pressed stays where it was seen. A key, or a request of a screen reader, comes after all that is left has been scrolled. A list that is asked to show a certain message shows that, and what is left is dropped. While someone holds something, such as a scroll bar, the wheel scrolls at once.

**The fill of a button takes 120 ms** to change when the pointer comes or goes. A press shows at once, and so does a change of the theme: a label could not be read on the way from one color to the other.

**The rules of ADR 0123 hold:** nothing moves by itself in a window without the focus, on a battery, or where the system asks for less motion. There the wheel scrolls at once, as before.

## Alternatives

- **Pages that slide or fade in.** They make everyone wait for what they asked for. A page is there at once.
- **Scrolling that goes on after the hand.** Touchpads do it in the system already, and for a wheel it takes away control.
- **Moving in each scrolling widget.** There are three of them, and each would need the same rules.

## Consequences

- A notch costs about a dozen frames instead of one. In the runs of `docs/performance.md`, without a window, half of the steps took at most 0.34 to 0.96 ms with their frame, 99 of 100 at most 0.66 to 1.9 ms, and the slowest one 6.2 ms.
- What scrolls is found by the place where the wheel was turned. If the app moves it from there within the fifth of a second that a notch lasts, the rest of the notch is lost, or goes to what is around it. A jump in one list also ends the scrolling of another one. Both are rare, and less than what was turned is missing.
- Only a program that draws the frames asked for scrolls so. In tests without a window the wheel scrolls at once unless a test wants it otherwise.

## Testing

- That the parts add up, get smaller, and go by the time, that a press or a jump ends them, that a key comes after them, that they stay with what they began with, and that nothing asks for frames at the end of a list.
- That a button passes through colors in between, turns round halfway, and shows a press or another theme at once.
