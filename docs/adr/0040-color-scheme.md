# 0040. The system's color scheme

- Status: Accepted
- Date: 2026-12-08

## Context

Users set their system to light or dark, and the app follows. On Iced it did; the in-house window layer did not know of the setting, so the app could not leave Iced without losing it.

## Decision

- **The window layer tells the app:** `Event::ColorSchemeChanged(Option<ColorScheme>)`, with `None` for a system without a preference. It comes once at the start, before the first frame, if there is a preference, and whenever it changes. `Context::set_dark_title_bar` changes the title bar while the window runs.
- **The toolkit asks the app:** `App::color_scheme_changed` turns the preference into a message. An app that does not implement it keeps its colors. The title bar follows `App::theme`.
- **Windows:** `AppsUseLightTheme` in the registry, read again on every `WM_SETTINGCHANGE`. The message comes rarely and for any setting; reading one number is simpler than telling them apart.
- **macOS:** the app's `effectiveAppearance`, by key-value observing. The window has an appearance of its own, for its title bar, so the window's would say nothing about the system.
- **Linux:** the settings portal, `org.freedesktop.portal.Settings`, which GNOME, KDE and others implement. X11 and Wayland share it.
  - It is spoken to over D-Bus, with a client of our own in safe Rust: authentication, method calls, replies and signals, with every message read checked against its bounds. It has only the types this needs. Loading libdbus was the other choice: about as much code, but `unsafe`. Accessibility (step 6) needs D-Bus as well.
  - The client runs on a thread of its own, since a portal may have to start first. The window waits for it for at most 100 ms, counted from when it was asked, while the window itself is being made: enough for a portal that runs, so the app does not flash in the wrong colors. A later answer is a change.
  - On GNOME, "light" is the absence of a preference: the app gets `None` and decides.

## Not covered

- Accent colors, high contrast and reduced motion, which the same sources have.
- On X11 the title bar follows through `_GTK_THEME_VARIANT`, which GNOME's window manager reads and others ignore. On Wayland a compositor that draws title bars chooses their colors.

## Testing

- **Linux:** the client is tested against scripted bytes, broken ones included, and against a real `dbus-daemon` that each test starts. The portal there is the test itself: one that answers, an old one without `ReadOne`, one that starts later, and one that never says a word. Windows on X11 and Wayland go from dark to light to no preference.
- **Windows:** a window that was told otherwise gets `WM_SETTINGCHANGE`. **macOS:** a window whose app's appearance changes.
- **Toolkit:** every pixel of a frame changes with the theme, and an app that does not ask is left alone.
