# 0128. A finger on the screen

- Status: Accepted
- Date: 2026-12-30

## Context

ADR 0023 left touch out. Windows makes a mouse of a finger for such a program: a tap pressed, but a finger drawn over the messages scrolled nothing. On Wayland a finger did nothing at all. Many laptops have a touch screen, and there is nothing else on one that shows that it is not meant for the app.

## Decision

**The platform layer tells of one finger** and what it does: it touches, moves, is lifted, or is taken by the system. Others that come meanwhile are left out. It moves no pointer. Windows is told that these messages are handled, so it makes no mouse of them. On Wayland the title bar the app draws itself takes a finger as well: it moves the window and presses its buttons.

**The toolkit says what it means,** once for every widget and platform:

- A finger that is lifted within 8 px of where it began presses there, as a click does.
- One that goes up or down scrolls what is under it. The content stays exactly under the finger, so there is no smoothing.
- One that goes sideways drags what it began at: it selects text or moves a slider. Nothing scrolls sideways here.

**What was scrolled goes on when the finger is lifted while it moves,** and gets slower until it stops after about a second. It starts as fast as the finger was in its last tenth of a second. ADR 0126 turned this down for the wheel, as it takes away control. A finger has it back at once: the next touch stops everything and presses nothing. So does whatever else comes, and what is left is dropped.

**A button that is seen only under the pointer is shown before it can be pressed.** The first touch of a message shows its buttons, wherever on the message it is. Otherwise someone would delete a message with a button that was never there to be seen.

A button counts as seen once it was drawn. What a finger presses is what was there when it touched: if something else has come to that place since, it presses nothing.

**After any other touch nothing is under the pointer,** so no button looks as if it were still pressed.

**The mouse comes first.** A finger does nothing while a button of the mouse holds something, and a press of the mouse, its wheel or a key ends what the finger does.

**How fast a finger was goes by the time the system gives its events,** not by when the app gets to them.

**The rules of ADR 0123 hold.** Where nothing may move by itself, the content stops with the finger.

## Alternatives

- **What Windows makes of a finger** if the messages are left to it: wheel events in its own steps, later than the finger, and nothing of the kind on Wayland.
- **Holding a finger down** to show the buttons of a message or a menu. Nothing on the screen says that it can be done, and a touch is enough.
- **Two fingers,** to zoom. The size of everything comes from the system's settings.

## Consequences

- To scroll with a scroll bar, a finger has to begin sideways. It scrolls the content anywhere else.
- Not on X11, where it takes XInput2, and where most desktops send a finger as a mouse. Macs have no touch screens. A pen is still a mouse to the app.
- While a finger scrolls, and until what it scrolled stops, the window is drawn again up to once for each of the screen's frames.

## Testing

- That a finger scrolls as far as it goes, that a swipe goes on, gets slower and ends, that a touch stops it, that a finger that is taken away or moves off presses nothing, that text is selected, and that a message's buttons are shown first, also in the app's own list.
- That only the first finger is told of, with Windows' messages and with what a Wayland compositor says.
- By hand, with injected touches in the app's real window on Windows and in GNOME: drawn, swiped, stopped, a channel opened, a message's button pressed, and the window moved by its title bar. No real touch screen was there.
