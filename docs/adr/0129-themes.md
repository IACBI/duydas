# 0129. Themes, and calmer movements

- Status: Accepted
- Date: 2026-12-31

## Context

The app had one pair of colors, a dark one and a light one, and only the system said which. People look at a chat for hours, and what is easy on the eyes is not the same for everyone. All 22 screens were looked at again in several languages, sizes and brightnesses, this time for the eyes: what is too small, too long, too bright, or changes too suddenly.

## Decision

**There are five themes, each for the dark and for the light:** Amber, which is the one from before and stays the default, Sea, Forest, Lavender and High contrast. Whether it is the dark or the light one comes from the system unless the user chooses. Both choices are in the settings, take effect at once, and are kept on the device.

**A theme is only colors.** Every theme has the same thirteen, so no screen knows which one it has. What each has to fulfil is in tests: 4.5 to 1 for text on every background, 3 to 1 for outlines, scroll bars and the ring of the keyboard, and 7 to 1 for all text in High contrast. That includes what a main button says while it cannot be pressed. The ring never has a color like the accent, nor does the accent look like a warning. In the others, text has less than 17 to 1 to its background, as black on white and white on black tire the eye.

**The logo keeps its own color,** which the user chooses apart from the theme, and the discs of people keep theirs.

**Animations can be turned off.** Until now only the system could ask for that, and not every desktop can. Off means that nothing moves by itself: the logo, the ears, the fades and the wheel. `App::may_move` tells the toolkit.

**What changed at once and often now fades,** in the 120 ms that buttons already took (ADR 0126): the fill of the message under the pointer, check boxes, lists that open, and the ring around someone who speaks, which used to blink with every pause between words.

**Scroll bars are thin,** and widen while the pointer is on them. Before, they changed with every button that the pointer crossed in the content.

**A large logo has 60 frames a second** also for the wave, which goes several pixels from one frame to the next at 30. On the development laptop that takes the first screen from 4.7% to 6.4% of one core while its window has the focus (one run of ten seconds each).

**Text and room:**

- Captions are 13 px instead of 12, and no letter on a disc is smaller than 11.
- A message is at most 800 px wide, which is about a hundred characters in a line.
- The first screens stand in the middle of the window, a little above it, and not at its top.
- The settings are in two columns where there is room.

## Alternatives

- **Colors that users mix themselves.** Nobody could promise that such a theme can be read.
- **A theme for every channel or server.** It would be the taste of someone else.
- **Fading from one theme to the other.** Text cannot be read halfway (ADR 0126).
- **Pictures of the themes to choose from.** The list shows the whole app in a theme as soon as it is chosen.

## Limits

- **The colors of the system's own high contrast mode** are not taken over. High contrast has to be chosen here.
- **The window's icon** and notifications stay as they are.
- **The size of all text** comes from the scale of the system. The app has no setting of its own for it.

## Testing

- **The themes:** contrast of every pair that is used, that no two are the same, and that people's discs and every color of the logo can be seen on all of them.
- **The app:** that a chosen theme wins over the system, follows it if it is to, and is there at the next start, and that nothing asks for a frame with animations off.
- **The toolkit:** that fades begin and end, that a scroll bar widens only under the pointer, and that a button does not come back with an old fill.
- **By eye:** every screen in all ten variants, drawn without a window.
