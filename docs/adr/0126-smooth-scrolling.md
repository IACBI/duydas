# 0126. Smooth scrolling and soft colors

- Status: Accepted
- Date: 2026-12-30

## Context

A notch of the wheel moved everything by 48 px within one frame, so the eye lost its line. A button changed its color as abruptly. Frames that come by themselves exist since ADR 0123.

## Decision

**A whole notch is spread over about a dozen frames.** The first part comes with the notch itself, as it answers to a hand, and each frame scrolls a part of what is left. It goes by the time that has passed, not by the number of frames, so it takes as long on a slow computer. The sum is what it was before. More notches add up, and one the other way takes the place of what is left.

**The toolkit does it once for everything that scrolls,** by sending the wheel's event in parts. Lists and pages do not know about it, and what is left at the end of an inner one still goes to what is around it.

**Parts of a notch scroll at once.** They come from touchpads and fine wheels, which are smooth as they are.

**What someone does comes first.** A press stops the scrolling, so what is pressed stays where it was seen. A key, or a request of a screen reader, comes after all that is left has been scrolled.

**The fill of a button takes 120 ms** to change when the pointer comes or goes. A press shows at once.

**The rules of ADR 0123 hold:** nothing moves by itself in a window without the focus, on a battery, or where the system asks for less motion. There the wheel scrolls at once, as before.

## Alternatives

- **Pages that slide or fade in.** They make everyone wait for what they asked for. A page is there at once.
- **Scrolling that goes on after the hand.** Touchpads do it in the system already, and for a wheel it takes away control.
- **Moving in each scrolling widget.** There are three of them, and each would need the same rules.

## Consequences

- A notch costs about a dozen frames instead of one. By the measurements in `docs/performance.md` a step with its frame takes less than 1 ms.
- Only a program that draws the frames asked for scrolls so. In tests without a window the wheel scrolls at once unless a test wants it otherwise.

## Testing

- That the parts add up, get smaller, and go by the time, that a press stops them, that a key comes after them, and that nothing asks for frames at the end of a list.
- That a button passes through colors in between, turns round halfway, and shows a press at once.
