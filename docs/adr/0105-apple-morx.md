# 0105. Emoji of several characters on macOS

- Status: Accepted
- Date: 2026-12-27

## Context

Many emoji are written as several characters: families, flags, those with a color of skin, keycaps. The font says which of them belong together. Most fonts do so in `GSUB`, which is read since ADR 0027. Apple Color Emoji has no `GSUB`. It has `morx`, a table of Apple's own, so on macOS each part was shown by itself (ADR 0103).

`morx` is a list of small programs. Most are state machines that run over the glyphs and mark, change or join them.

## Decision

**`morx` is read, as far as the font for emoji needs it.** Of the five kinds of subtables, these three are read: one glyph for another, one for another by what is around it, and one for several. The two that insert glyphs or put them in another order are left out. In Apple Color Emoji, only features that are off by themselves use them.

**The features that the font has on by itself apply**, and no others. There is no way to choose any yet.

**What the specification leaves open is as in HarfBuzz 15.0.0**, whose source was read for that: what happens at the end of the text, when a program takes more glyphs than there were, and which characters a glyph then stands for.

**If a font has `GSUB` too, that is taken.** HarfBuzz takes `morx` then. Fonts with both are made for either, and `GSUB` has been in use here for longer.

**Half of the work was in pictures.** Emoji that look the other way, such as someone who walks to the right, are 108 glyphs in Apple's font that say in `sbix` which glyph they are the mirror image of. That is not in the specification. FreeType reads it too.

**A broken font does no harm.** Every step of a program and every glyph that it passes counts against the limit that shaping has already, so a program without an end is stopped. A broken subtable does nothing more, and the others still apply, unless its length is wrong: what comes after it cannot be found then.

## Limits

- **Other tables of Apple's are not read**: `kerx`, which moves glyphs, and `trak`. Text in a font that has only these is spaced by `kern`, if there is one, or not at all.
- **Scripts that need rules of their own**, such as Thai, do not get them from `morx` either (ADR 0027). Arabic is joined in the fonts for it that have `morx`.
- **`kern` does not see the glyphs that are gone.** In HarfBuzz it can, if there is no `GPOS`, and then a ligature and the letter after it are not moved together.
- **A glyph that is gone and then changed by another program is there again.** In HarfBuzz it stays away. No font is known that does so.

One more difference to HarfBuzz is on purpose. In text in Hebrew, Arabic, Thai and some other scripts, it leaves an empty place next to a couple whose two halves are glyphs of their own. Here they take the room of one emoji, as they do with CoreText.

## How it was tested

- **On fonts made by the tests**: all three kinds, the six ways in which a list of glyphs can be written, all four orders in which a program can run, programs without an end, and a table cut off at each byte or with each byte changed to four values. The one test on whole text has the same result as HarfBuzz.
- **Against HarfBuzz on random fonts**: 180,000 texts in 15,000 fonts with one to ten random programs each. Glyphs, clusters and widths were the same in all of them. The fonts keep to what HarfBuzz expects of a font: it does not run a program that could begin with a glyph of no class, and knows one of the six ways only for some of the uses.
- **Against HarfBuzz with the fonts of macOS 26**, once in CI:
  - Apple Color Emoji: all 5,244 sequences in Unicode's list, 6,000 texts of several of them, and 6,000 texts of their parts in any order. Everything was the same, including the places. In 6,000 texts from right to left, only the places of couples were not.
  - 80 other faces that have `morx` and no `GSUB`, with 1,432 words in Latin, Arabic and Thai letters: the glyphs were the same but for one word in Thai. Marks and spaces were not always, mostly as `kerx` is not read.
- **75 defects** were put into the code. The tests missed nine at first, and catch all of them now.
- **By eye**, on pictures made on macOS: couples, a family, a flag, a color of skin, a keycap, and people who walk in both directions. Couples between letters in Latin, Hebrew, Arabic and Thai were next to a picture of the same text by CoreText, and were in the same places.
- **In CI**, on all three systems: that a color of skin, a heart and the rainbow flag are one glyph in the system's font, and on macOS and Linux that a family, a keycap and two flags are too.
