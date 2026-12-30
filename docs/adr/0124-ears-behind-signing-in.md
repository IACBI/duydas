# 0124. Ears behind signing in

- Status: Accepted
- Date: 2026-12-30

## Context

The logo moves on the first screen (ADR 0123), and all around it was empty. That record left the background still, because drawing the whole window anew costs too much. Thin lines are only a small part of the pixels, so the question was asked again, with four sketches that fill the window. This is the one that was chosen.

## Decision

**Small ears are all over the window,** each the fold of an ear in one thin line, 62 logical pixels apart and a little out of line. Each has a direction of its own while there is nothing to hear.

**They turn to what they hear.** A sound begins at one of the sides every nine to sixteen seconds and goes through the window. The ears that it reaches turn to where it came from and are easier to see, and then forget it. Typing in a field is a sound from there, which tells those who see the screen no more than the dots in the field for a password do. Near the pointer they turn to the pointer.

**They leave room for what is to be read.** None is behind the logo, a text, the form or the list of languages, and around those they fade.

**They are only where there is nothing else to look at:** while the app opens, on the form, and when it asks about signing out or does it. Behind messages they would be in the way.

**They have the color that the user chose for the logo.** They rest whenever the logo does (ADR 0123): while another window has the keyboard, on a battery, and if the system asks for less motion. A screen reader is not told of them.

### How it works

`Ears` is a widget around the content of that screen, inside of what scrolls, so all of it is in the same coordinates. `Scrollable::fills` has the content be at least as high as the window. The places and directions come from the row and the column alone, so an ear stays the same one when the window becomes larger.

An ear is drawn once for each of 256 directions in which it is shown, as a `Stamp`, and only copied from then on. While all of them rest, the widget looks eight times a second whether the pointer is there or a sound is due, and the renderer finds that nothing changed. While any turns, it is 30 times. Those that are out of view or behind something do nothing.

## Measured

A release build on the development laptop, whose processor was also busy with other programs, at a scale of 125 %, together with the logo:

| Window | Load of one core |
|---|---|
| Usual size | 4 to 5 % |
| Maximized | 8 to 9 % |

While another window has the keyboard, nothing is drawn. Fewer frames a second made no difference that could be measured.

That is more than the 3 % that the logo alone was to stay under. It is there only until someone is signed in, and only while they look at it.

## Alternatives

- **Voices on paths into the logo, handwriting that answers itself, and strokes that line up as one large ear.** They were sketched and may come back.
- **Soft light or a gradient that moves.** All pixels change in every frame: a quarter of a core and more.
- **The graphics card.** The app does without one (ADR 0024).

## Testing

- **The ears** by numbers: that they are all over the window, that a sound turns the near ones first and is forgotten, that only those near the pointer turn to it, that none turns too far in a step, and that nothing is behind what there is to read.
- **The app:** that nothing on that screen asks for a frame while the user is elsewhere.
