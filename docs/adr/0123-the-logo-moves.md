# 0123. The logo moves

- Status: Accepted
- Date: 2026-12-30

## Context

The first screen was a form on an empty background, and nothing showed that the app was at work while it connected. The logo (ADR 0122) is a D with the fold of an ear, and its groove leads from the edge into the ear, as a sound goes. The toolkit draws only when something happens (ADR 0031), so nothing in it could move by itself.

## Decision

**What moves is in the logo, and nowhere else** (but for what ADR 0124 added). On the first screen it is large and moves. At the top of the side panel it is small and still, but for while the app connects and while the pointer is on it. The background never moves: to draw a window of 1100 by 720 anew thirty times a second takes a quarter of a processor core, and one of 1920 by 1080 more than half.

**There are three movements.** Something passes through the groove and widens it, the groove rolls up and out again, or drops go into the ear. Every ten seconds or so the movement comes to rest and another one follows. The user can choose one that stays.

**There are two shapes,** the fold and one in a single line. While the pointer is on the logo it flows slowly into the other one, and back when the pointer leaves, from wherever it is. The groove never breaks on the way: both of its edges are known in both shapes, place by place, and the change runs along it from its mouth into the ear.

**The user chooses the shape, one of four colors and the movement** in the settings. None of them changes the logo by which the app is recognized outside, nor the accent of the interface. The color never changes by itself.

**Nothing moves** while the app does not have the keyboard, while the computer runs on its battery, and if the user has asked their system for less motion. Then the logo has its shape at once, any movement comes to rest within half a second, and it is drawn no more. The same goes for a logo that is scrolled out of view.

### How it works

A widget asks for its next frame while it draws, with `DrawCx::draw_again_in`, and goes by the time of the frame, not by how many there were. The window's loop waits for events of the system, each in its own way, so one thread of ours sleeps until the earliest frame that anybody asked for and wakes the loop. It is there only once something has moved. A frame that is wanted sooner while the thread is in its last sleep may come that much late, once.

`DrawCx::sketch` draws a shape that is another one in each frame: areas, and lines with a width at each place, with nothing kept. The logo at rest is a `Drawing` as before.

The movements in which the outline goes about a pixel from one frame to the next get 30 frames a second. The flow, and the groove that rolls up, get 60.

Windows is asked with `SystemParametersInfoW` and `GetSystemPowerStatus`, macOS with `NSWorkspace` and `IOPSGetTimeRemainingEstimate`. On Linux the desktop's portal tells of less motion since version 1.21, older ones pass on GNOME's own setting, and the kernel says whether a battery runs down. All but the portal are asked at most every ten seconds, and only while something is drawn.

## Measured

A release build on the development laptop, whose processor was also busy with other programs, with the first screen in a window of the usual size at a scale of 125 %, 30 frames a second: 1.6 to 2.1 % of one core. Drawing the logo itself is 0.05 to 0.17 ms a frame. At rest the app does nothing, as before.

## Alternatives

- **A film or a series of pictures.** It cannot turn round where the pointer leaves, and needs a set for each color, scale and shape.
- **Fading one shape into the other.** The groove falls apart halfway. It was tried and looked like a stain.
- **Timers of each system** instead of a thread. Four of them, each with its own way into the loop, for the same result.
- **The graphics card.** The app does without one (ADR 0024).

## Limits

- **On a touch screen** a tap should do what the pointer does, where the system passes it on as one. That has not been tried.
- **A desktop whose portal does not tell** of less motion: the logo moves there all the same. The app has no setting of its own for a logo that never moves.
- **What the system is asked** may be ten seconds old. A portal that starts after the app is heard from its next change on.

## Testing

- **The motion** by its pixels: that it begins and ends as the shapes at rest, that no frame is far from the one before, that the groove is open all the way, and that it turns round without a jolt.
- **The toolkit:** that frames are asked for only while something may move, and that the thread ends soon after the window.
- **The systems:** that each one answers; the portal, new and old, on a bus of its own; the kernel's files with a mouse's battery beside the computer's.
- **The app:** that the logo moves until there is a connection and then only for the pointer, and that what was chosen is kept.
