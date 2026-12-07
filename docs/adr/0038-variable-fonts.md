# 0038. Variable fonts

- Status: Accepted
- Date: 2026-12-08

## Context

ADR 0026 left variable fonts at their default instance and CFF2 out. That was enough for Windows, where `Fonts::system` uses static fonts. The other systems' UI fonts are variable:

- macOS has San Francisco only as `SFNS.ttf`, whose default instance is regular but drawn for large sizes (an optical size of 28);
- GNOME's Adwaita Sans and Ubuntu's Ubuntu Sans are variable, with no static files beside them;
- Noto Sans CJK's variable versions default to Thin, and some come as CFF2.

Without instances, those systems would have no headings in their own font, or thin Japanese text.

## Decision

- **`Font::with_variations`** gives an instance: a font that shares the data, with its own id, so the glyph cache and the shaping caches keep instances apart without knowing about them. `Font::axes` lists the axes. Values are held to their axes' ranges.
- **What an instance changes:**
  - TrueType outlines, from `gvar`: shared and private points, intermediate regions, inferred deltas, and components of composite glyphs;
  - CFF2 outlines, from `blend` and `vsindex`. The CFF interpreter runs both versions;
  - advances, from `HVAR`, or from `gvar` in a TrueType font without it;
  - kerning and mark positions, from the variation indices in `GPOS`;
  - which features apply (`FeatureVariations`);
  - the weight the font reports.
- **`avar`** version 1 bends the axes. Of version 2, only what version 1 has is read.
- **Malformed fonts fail, never panic,** as in ADR 0026. The deltas a glyph reads count against its work limit, those of a kerning pair against the text's, and a font's regions and axes are limited.
- **Rounding follows HarfBuzz:** outlines keep fractions, and advances and positions round to whole font units, halves up.

## Not covered

- `MVAR`: line metrics are those of the default instance.
- `VARC`, and glyphs beyond 65,535.
- Overlapping contours, common in variable fonts, are summed by the rasterizer. Where two edges cross in a pixel, it can come out darker than it should.

## Testing

- **HarfBuzz 15.0** on 9 settings of Segoe UI Variable, Bahnschrift, Cascadia Code, Sitka and Noto Sans JP, and 8 of the CFF2 fonts Source Sans 3 and Noto Sans CJK: the outlines' areas and boxes of every glyph, or of a sample of the large fonts', every advance, and five texts with kerning and marks. They agree, but for one mark in Bahnschrift that is placed a font unit away.
- **Hand-built fonts** cover each table, at the default instance, between and at the ends of the axis. They join the truncated and corrupted fonts ADR 0026 tests with.
- **Installed fonts:** every variable font on the machine, at both ends of all its axes. On CI's Macs that includes San Francisco.
