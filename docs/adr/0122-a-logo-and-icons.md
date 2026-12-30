# 0122. A logo and icons

- Status: Accepted
- Date: 2026-12-30

## Context

The app had no face: Windows showed its general icon in the title bar and the taskbar, and nothing on the first screen said whose it was. Every button was words, also those for which everyone knows a sign, and the two or three on each message took more room than some messages.

## Decision

**The logo is a D with the fold of an ear in it.** It has one shape and one color wherever the app is to be recognized: the window, notifications on Windows, the first screen, the top of the side panel, and the README. The color is a turquoise, darker on something light. The accent of the interface stays amber, so the logo is never taken for a button.

**The icons are full shapes with their details cut out,** like the logo. They have the color of the text around them, and are drawn at the size in pixels at which they are shown.

**An icon stands alone only where it is widely known:** answering, reacting and deleting on a message, attaching, sending, the microphone, the people, the settings, showing a password. The pages in the side panel and joining a call have words beside the icon. Signing in and out, banning, and every question whether something is really to be deleted have words alone.

**A button with only an icon says its name.** `Button::tip` shows it beside the button as soon as the pointer or the keyboard is on it, and names the button for screen readers. There is no delay: the toolkit has no timers (ADR 0031). There is one tip at a time, for the pointer or for the keyboard, whichever went somewhere last, and none for a button that is scrolled out of view.

**Leaving a call is red,** the only button that is. The one for the microphone shows how it is now, and its name says what a press does.

**The button that attaches is after the field,** beside the one that sends. Before it, the way back from the field to the messages by keyboard would be one step longer.

### How they are drawn

`Drawing` has paths as SVG writes them, a part of it: absolute commands, each with its letter, and arcs of circles. The rasterizer for glyphs fills them, a line covers what is within half its width of it, and what is cut out is taken from what is there. The result is kept for each size. There is no file to load and nothing to parse from outside.

The window gets the logo in eight sizes. Windows makes its icons from the next larger one, again when the window comes to a display with another scale. On X11 it is `_NET_WM_ICON`.

## Alternatives

- **An icon font or a ready set.** It would be a dependency (ADR 0021), and look like many other apps.
- **Icons without words everywhere.** Smaller, but nobody can guess the sign for roles or for the record.
- **The icon as a resource in the program's file.** The file itself would have it too, but that takes a resource compiler in the build. It belongs to packaging.

## Limits

- **The program's file** has no icon in Explorer yet, and neither has a shortcut to it.
- **On macOS and Wayland** the icon comes from how the app is installed, and there is no package yet.
- **The icon's color** is for the color scheme at the start. After a change it stays until the next start.
- **A tip** cannot be sent away with Escape. It goes when the pointer or the keyboard leaves the button.
- **Notifications on Linux** have no icon of the app. The desktop takes it from the installed package.

## Testing

- **The toolkit:** paths, lines and what is cut out, by their pixels; that an icon has the color around it; that a tip is there only while someone is at the button, and names it.
- **The interface:** that every icon can be drawn and does not touch its edge; the logo at points along its fold; its contrast.
- **The window:** which size is taken, that Windows makes icons from it, and what an X server has for the window.
- **The real app** through UI Automation on Windows and AT-SPI on Linux, as a screen reader uses it, and by eye on Windows.
