# 0039. System fonts

- Status: Accepted
- Date: 2026-12-08

## Context

The toolkit has window backends for every system, but `Fonts::system` worked only on Windows (ADR 0031). The app cannot leave Iced until it has fonts on Linux and macOS.

It needs Turkish and English in one font, Japanese with Japanese kanji shapes, and semibold headings.

## Decision

- **macOS:** files in `/System/Library/Fonts`, where macOS has kept them for years. San Francisco (`SFNS.ttf`) for text, then Hiragino Sans W3 and W6, SF Hebrew, Apple Symbols and Zapf Dingbats. San Francisco is variable (ADR 0038): its weights are 400 and 600, its optical size that of text. Core Text was the other choice; it would add bindings to find the files whose names are known.
- **Linux:** fontconfig, the only thing that knows which fonts are there and which the user prefers. It is loaded at run time, as X11 and Wayland are.
  - Text: the best match for `system-ui`, then `sans-serif`, that has the Turkish letters. Without one, any font with Latin letters.
  - Headings: the semibold of the same family, or what is closest to it there. A variable font gives it exactly.
  - Japanese: the same query for the language `ja` and a few kana and kanji, so kanji do not come in their Chinese shapes. It is left out if the font for text has them.
  - Cyrillic, Greek, Hebrew and symbols: a font for each that the fonts so far lack.
  - Bitmap and color fonts are passed over, and so is a font that cannot be parsed: the next best takes its place.
- **Windows** has the fonts it had.
- **Fallbacks are optional everywhere.** A missing one costs coverage; only a missing font for text is an error.
- **Font files are mapped into memory,** not read. Only the pages in use take up memory, and the system shares them between programs. The Japanese fonts are tens of megabytes. A mapping is kept for the program's life, so a font's data can be `&'static [u8]`, and `duydas-text` takes that besides `Arc<[u8]>`.
  - A mapped file that is cut short ends the program when it is read. Package managers replace font files rather than write to them, and other programs map fonts too.
  - 32-bit Unix systems read the files instead.

## Not covered

- Fonts for other scripts than these on Linux, such as Chinese or Korean text the Japanese font lacks; emoji in color, which need color glyphs (ADR 0026).
- Fonts installed or settings changed while the app runs: they show after a restart.
- San Francisco's tracking (`trak`), which brings letters slightly closer at text sizes.

## Testing

- On each system, CI draws English and Turkish from `Fonts::system`, checks that the UI font has all the Turkish letters, and that headings are heavier. On Linux, where CI installs Noto Sans CJK, and on macOS it draws Japanese too; Windows may come without its Japanese fonts. Outside CI, a Linux system without fonts skips the tests.
- fontconfig's answers are tested for coverage and duplicates, and for a query no font fits.
- By hand in Docker (Debian 13): DejaVu alone, no fonts at all, 331 faces, and Inter Variable as `system-ui`.

| `Fonts::system` | First call | Later calls |
|---|---|---|
| Windows 11 | 0.9 ms | 0.03–0.05 ms |
| Debian 13, 331 faces | 7 ms | 2 ms |
