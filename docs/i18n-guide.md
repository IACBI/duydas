# Localization guide

Duydaş launches in **English (en-US)**, **Turkish (tr-TR)** and **Japanese (ja-JP)**. en-US is the source and fallback language.

## How it works

- Messages are [Fluent](https://projectfluent.org/) files in `locales/<tag>/`, one file per feature area (`common.ftl`, `chat.ftl`, `settings.ftl`, …).
- The build generates a `Key` enum from `locales/en-US`, so code refers to `Key::ComposerPlaceholder` instead of a string id. A typo is a compile error.
- All locales are embedded in the binary. Switching language builds a new `Localizer` and the UI redraws; no restart and no file I/O.
- At startup the app goes through the operating system's language preferences in order and takes the first supported one (`tr`, `tr-CY` → tr-TR; `ja` → ja-JP), or en-US if none match. What the user picks in the app comes before that, also at the next start (ADR 0111).
- A message that is missing or fails to resolve falls back to en-US for that message only. Releases must have no fallbacks: `cargo xtask i18n-check` checks message coverage and variables, and the tests check that every shipped locale has every key.

## Adding or changing UI text (developers)

1. Add the message to the right `locales/en-US/*.ftl` with a comment that explains where it appears and documents every variable:

   ```ftl
   # Placeholder in the empty message box.
   # Variables:
   #   $channel (String) - channel name without the leading #, e.g. "general"
   composer-placeholder = Message #{ $channel }
   ```

2. Use it: `l10n.tr_args(Key::ComposerPlaceholder, &args!(channel = name))`.
3. Add the tr-TR and ja-JP translations before the PR is merged.
4. Run `cargo xtask i18n-check`.

Rules:

- Never build sentences by concatenating strings; give translators the whole sentence with variables.
- Pass **numbers** as integers when a plural form depends on them. An integer variable selects the plural variant and is inserted with locale grouping (`1.234` in Turkish).
- Format dates and times with `l10n.format_date` and `l10n.format_time`, never by hand.
- Uppercase with `l10n.uppercase`. `str::to_uppercase` turns Turkish `i` into `I` instead of `İ`.
- Don't inflect the product name inside Turkish sentences (`Duydaş'a`); phrase around it.
- Limits on user input count grapheme clusters, not bytes or `char`s. `duydas-text` provides the segmentation. A limit that the server sets is in what the server counts, such as the bytes of a message.

## Translating (no Rust needed)

1. Copy the en-US message id and translate the text after `=`. Keep `{ $variables }` and `{ message-references }` as they are.
2. Use your language's plural categories. Turkish usually needs no plural selector after a number (`{ $count } mesaj`); Japanese has none (`{ $count } 件のメッセージ`).
3. Run `cargo xtask i18n-check`. It reports missing messages, unknown variables and messages that don't exist in en-US.
4. Try the pseudo-locale (`[Þšéûðö]` in debug builds) to see whether a layout can absorb longer text.

## Adding a language

Open a [new language issue](https://github.com/IACBI/duydas/issues/new?template=new_language.yml), then add `locales/<tag>/` with all files. In `crates/duydas-i18n/src/locale.rs`, add the `UiLocale` variant and its `SHIPPED` entry, and update the tag lookup, autonym, negotiation and the `UiLocale::lang()` mapping (adding a `Lang` variant in `format.rs` if needed). Then add the language's CLDR rules (plural categories, grouping separator, long date pattern and month names, short time pattern, any casing rules) to `crates/duydas-i18n/src/format.rs` with tests.

## Text input (IME) test matrix

The composer must handle input methods correctly. **Enter while a composition is active must commit the composition and never send the message.** Run this matrix on each release candidate and record results in the PR:

| Platform | Input method | Preedit shown inline | Candidate window at caret | Enter commits, does not send | Shift+Enter newline | After commit, Enter sends |
|---|---|---|---|---|---|---|
| Windows 11 | Microsoft IME (Japanese) | | | | | |
| macOS | Japanese Input (Romaji) | | | | | |
| Linux Wayland (GNOME) | IBus + Mozc | | | | | |
| Linux Wayland (KDE) | fcitx5 + Mozc | | | | | |
| Linux X11 | fcitx5 + Mozc | | | | | |
| Linux X11 | IBus + Mozc | | | | | |

Also check:

- switching keyboard layouts with Win+Space while the window is focused;
- moving the window between monitors with different scaling, also while composing;
- switching UI language during a composition;
- closing the window while dragging its border.

For the in-house window layer (ADR 0023), run `cargo run -p duydas-sys --example window` on Windows 10 version 1703 or later. It has no composer, so check that the preedit appears in brackets in the title bar, the candidate window follows the caret area, and Enter commits the text once. Also move the window between monitors with different scaling during a composition, and close it while resizing.

Run the same example on an X11 session (ADR 0035), with `XMODIFIERS=@im=ibus` and with `XMODIFIERS=@im=fcitx`, and check:

- the preedit and the Enter commit, as above;
- a dead key (`´` then `e`) types `é`, also in a password field while IBus or fcitx5 runs;
- the window appears with its first frame already drawn, under a compositing window manager too;
- changing the desktop's scale (`Xft.dpi`) resizes the window and keeps its layout;
- text copied with Ctrl+C can still be pasted after the window closes, when a clipboard manager runs;
- the same checks under XWayland on a GNOME or KDE Wayland session (`DUYDAS_WINDOW_BACKEND=x11`).

Run it natively on GNOME (IBus) and KDE (fcitx5) Wayland sessions too (ADR 0036), and check:

- the preedit, the candidate window's position and the Enter commit, as above;
- on GNOME, the window's own title bar: drag it to move, double-click it to maximize, use its three buttons, right-click it for the menu, and resize from each edge and corner;
- at a fractional scale (125% or 150%), sharp text and shapes, also after moving the window to an output with another scale;
- touchpad scrolling at a sensible speed, in both directions;
- copying to and pasting from other apps, both native Wayland and XWayland ones.

And on macOS 11 or later (ADR 0037), with the Japanese, Korean (2-Set) and Pinyin input methods, and check:

- the preedit, the candidate window's position and the Enter commit, as above;
- a dead key (Option+E, then `e`) types `é`;
- the emoji picker (Control+Command+Space) inserts an emoji;
- a click during a composition commits it;
- sharp drawing on a Retina screen, also after moving the window to a screen with another scale;
- resizing by the border and going full screen and back, without stretched or blank frames;
- touchpad scrolling at a sensible speed, in both directions;
- Command+Q, Command+W, Command+H and Command+M, Control+Command+F for full screen, and Quit from the Dock.

## Fonts

Japanese text needs Japanese glyph forms: many kanji share a code point with Chinese characters that look different. The app therefore draws them with the system's Japanese font, whatever language the system is in; on Linux, unless the desktop's own UI font has them ([ADR 0039](adr/0039-system-fonts.md)).

## Supported syntax

Duydaş parses FTL itself (ADR 0022). It supports messages, terms, attributes, comments, multiline text, variables, message and term references, string and number literals, and select expressions (plural categories and exact numbers such as `[0]`). It does not support functions such as `NUMBER()` or parameterized terms; the code passes values in already formatted, e.g. `$countText` next to `$count`. Unsupported syntax fails the build with the file, line and column; `cargo xtask i18n-check` adds the checks across locales.
