# 0127. Every screen looked at

- Status: Accepted
- Date: 2026-12-30

## Context

The new interface (ADR 0121 to ADR 0126) came in parts, and each part was looked at by itself. So all of it was looked at together: 66 states of the app in seven combinations of language, theme, window size and scale, and the movements frame by frame. Most of it was right. This is what was not, and the rules that follow from it.

## Decision

**What can be typed in or opened has an edge that can be seen.** Fields and lists had the edge of a card, which is only there to look calm. The theme has another color for them, `outline`, with a contrast of at least 3 to 1.

**What takes something away is red** when the app asks whether it is meant. Signing out with messages that were not sent is one of them. Before, it had the color of the button that sends a message. Lifting a ban takes nothing away, and where there are several ways to do it no button stands out.

**What the keys lead to is shown with the ring around it.** Lists and pages scrolled only as far as the button itself. After a press they still do, as the pointer may be on what was pressed.

**The first screen welcomes only who comes.** Signing out has a heading of its own, and the forms have a smaller logo, so each fits into the window that the app opens at first.

**An error takes the place of the hint that says the same,** and stands at the field that it is about.

**A page is at most 800 px wide,** and the ways back from it are beside each other where they fit. A name at the left and its button at the right belong together, which nobody saw across a wide screen.

**A tip may be below its button.** That of the microphone covered the line that says which call it is.

**Buttons say what they do in common words:** "Remove", "Lift ban" and "Revoke" instead of "Take out", "Let back" and "Take back". The Turkish and Japanese words were read again too.

**The logo is as round while it moves as when it rests.** The line was drawn through places that are equally far apart, which cut off its corners. It now also goes through every turn of its path.

## Alternatives

- **Pictures that a test compares.** Every deliberate change would fail it, and the fonts of the systems are not the same. The rules above have tests of their own where they can be put in numbers.
- **The microphone and the button that connects again on one line.** One would take the place of the other when the trouble is over, and someone could open the microphone without wanting to.
- **Showing the words that were looked for in what was found.** It would help, but it is something new and not a repair.

## Consequences

- New buttons that take something away use the red style, and new fields the edge in `outline`.
- The pictures were made without a window. A touch screen, and macOS and Wayland, were not looked at.
- While the groove of the logo rolls up, the D is without an ear for a little more than half a second. That is how it was chosen.
