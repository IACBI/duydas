# 0102. Emoji in color

- Status: Accepted
- Date: 2026-12-27

## Context

So far, an emoji is shown in the color of the text, in the shape that a font for symbols has for it, or as a box. Reactions (ADR 0100) are nothing but emoji, and people write them in messages. Each system has a font with its emoji in color, but not in the same way:

- **Windows**: Segoe UI Emoji describes each as a stack of outlines, each filled with one color (`COLR` version 0 with `CPAL`). On Windows 11 the font also has a second description with gradients (version 1).
- **macOS**: Apple Color Emoji has PNG files in several sizes (`sbix`).
- **Linux**: Noto Color Emoji has PNG files in one size (`CBDT`), or on some distributions only `COLR` version 1.

## Decision

**The first step is `COLR` version 0, which makes them colored on Windows.** `Font::color_layers` gives the layers of a glyph from the bottom to the top, each with a glyph and a color. The font's first palette is used. PNG files in fonts are the next step, for which there is a decoder (ADR 0101).

**Each emoji is made a picture of once, in the size it is shown in, and then drawn as one.** Segoe's have 16 layers on average, and up to 120. Drawn one by one from the glyph cache (ADR 0030), a single message of 16 KiB full of emoji took 30 ms in each frame. As pictures, it takes 0.4 ms, hardly more than letters. The pictures stay as long as they are drawn. If there are more than 8 MB of them, those that the last two frames did not need are dropped. A layer without a color has that of the text. If the text is partly transparent, the whole picture is.

**An emoji goes to the first font with colors that has it**, wherever that font is in the list. An emoji is a grapheme cluster with a character that Unicode shows in color by default (`Emoji_Presentation`), or one that can be an emoji (`Emoji`) and that U+FE0F follows, which asks for color. With U+FE0E, which asks for the opposite, the order of the list decides as for any other text. `❤` alone is a sign in the color of the text, and `❤️` is red.

**What follows an emoji stays with the font from before it.** Fonts for emoji have digits and a space too, for the keycaps. Without this, the 10 in `👍 10` would look different from any other.

**A line with emoji is as high as one without.** Other fonts on a line can make it higher (ADR 0029), but Segoe UI Emoji sits so differently on its line that a paragraph with emoji would have had uneven lines. Emoji fit into the height of the text's font.

## Limits

- **On macOS and Linux, emoji look as before** until the fonts with PNG files are read.
- **Fonts that only have `COLR` version 1 have no colors here.** It needs gradients and ways of blending that the renderer does not have.
- **Windows has no flags of countries.** Its font shows the two letters of the country instead, and so does the app.
- **A sign that only a font with colors has is in color**, also if the text asks for the opposite.
- **Some emoji are dark**, such as 🎵 in Segoe UI Emoji, and hard to see on a dark background. That is how the font has them.
- **Emoji stand on whole pixels**, unlike letters, which stand on quarters of one.

## How it was tested

- **On fonts made by the tests**: the order of the layers, colors, the color of the text, where the first palette begins, layers and colors that the font does not have, both tables cut off at each byte and with each byte changed. Which font each emoji goes to, with both selectors, with keycaps, and what follows them. Pictures put together from parts, and that each is made only once.
- **What comes out on the screen**, by the colors of single pixels, also for text that is partly transparent.
- **On Windows with its own font**: lines with emoji have the height of others. It has colors for all twelve emoji that can be put under a message. A picture with those, a family, a skin tone, a profession and keycaps was looked at by hand.
- **Speed**: on the development computer, a message of 4,096 emoji, in a frame where nothing changed. An independent reviewer found that this was slow at first.
