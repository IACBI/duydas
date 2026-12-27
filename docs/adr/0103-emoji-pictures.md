# 0103. Emoji that are pictures in the font

- Status: Accepted
- Date: 2026-12-27

## Context

On Windows, emoji are drawn from layers of outlines (ADR 0102). The fonts of the other two systems have a PNG file for each emoji:

- **macOS**: Apple Color Emoji has them in several sizes, in the table `sbix`.
- **Linux**: Noto Color Emoji, as Debian and Ubuntu have it, has them in one size of 136 × 128 pixels, in `CBDT`. `CBLC` says where each is. This font has no outlines at all, and so far it was refused for that.

There is a decoder for PNG files (ADR 0101).

## Decision

**`duydas-text` finds the file, and the toolkit decodes it.** `Font::picture` gives the PNG file of a glyph with its place and how many pixels it has per em. The text crate stays without dependencies. A font whose glyphs are all pictures is a font like any other now, with glyphs that have no outline.

**Of several sizes, the smallest that is large enough is taken**, and otherwise the largest. The picture is brought to the size of the text by averaging, once for each size and transparency, and then drawn from the cache of ADR 0102.

**Linux is asked for one font with colors**, the first of those that fontconfig gives for `emoji` whose colors can be shown. Which one comes first is set in fontconfig's own files. Fonts with colors are still never taken for other text. On macOS it is Apple Color Emoji, at the end of the list.

**A font may have layers and pictures.** Then the layers are taken, as they are sharp in any size.

**A broken font does no harm.** At most 262,144 entries of `CBLC` are looked at for a glyph, and no picture may have more than 4 million pixels. If one of the tables for colors is not all in the file, the font is taken without colors.

## Limits

- **On macOS, emoji that are made of several are shown one after the other**, such as families, flags and those with a color of skin. Apple's font says in a table of Apple's own (`morx`) which belong together, and only `GSUB` is read here. That is the next step. (Since ADR 0105 they are one.)
- **Fonts that only have `COLR` version 1 still have no colors.** On distributions with such a font, emoji look as before.
- **Other kinds of pictures are not shown**: JPEG, TIFF and PDF files in `sbix`, mirrored glyphs in it (until ADR 0105), and bitmaps in `CBDT` that are not PNG files.
- **Text that is larger than the font's pictures has emoji with visible pixels.** For Noto Color Emoji, that begins at 109 pixels per em.
- **The first time an emoji is shown costs about 0.2 ms.** A message with 1,200 different ones takes 0.2 seconds once.

## How it was tested

- **On fonts made by the tests**: `sbix` with several sizes, glyphs that say they look as another one, and those that do so in a circle. All five ways in which `CBLC` can list glyphs, and the three in which `CBDT` can have a PNG file. A font without outlines. All three tables cut off at each byte, and with each byte changed to four values.
- **On a `CBLC` made to be slow**, with 40,000 sizes that share a list of 40,000 entries: it is given up at once, and took seconds before there was a limit.
- **What comes out**, by the place, the size and the colors of single pixels, also for text that is partly transparent.
- **With Noto Color Emoji**: all 4,082 pictures were decoded, and a picture with families, colors of skin, flags and keycaps was looked at by hand. On Linux, it is found by fontconfig, in the tests too.
- **On macOS, only by CI**: that the font is found and has a PNG file for each of the twelve emoji that can be put under a message. Nobody looked at them there.
- **Speed**: on the development computer, a message of 4,096 emoji takes 0.4 to 0.9 ms in a frame where nothing changed.
