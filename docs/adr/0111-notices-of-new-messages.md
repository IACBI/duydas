# 0111. Notices of new messages

- Status: Accepted
- Date: 2026-12-27

## Context

Messages arrive at once, but whoever is in another window does not learn of them. The app knew of messages in other channels and told nobody. People also did not learn that someone answered them (ADR 0098, ADR 0099).

A notice shows up outside of the app: over other programs, on a shared screen, maybe on the lock screen. The system keeps it as it likes, while the app encrypts what it keeps itself (ADR 0077).

There is no installer and no app bundle before Phase 6. Newer ways to notify need one of these on Windows and macOS.

## Decision

**The user is told while the window does not have the keyboard,** of every message that someone else writes in any of their channels. That is the only thing the app can know about whether somebody looks. A window that never had the keyboard counts as one that nobody looks at. The user's own messages from another device are not told.

**There is one notice for everything.** It has the newest message: who wrote, in which channel, and its beginning in one line, without what turns the direction of text. If there are several, their number is below that. An answer to the user says so, and stays when other messages come after it. Only another answer takes its place. On Windows, the notification before is taken back first, as the next one could otherwise wait until that one had its time.

**It goes away when the user comes back,** when its message is deleted, when the user is not in its channel any more, and with the session. If others came too, it shows the one before instead. For that, the app remembers the last 100. If only a message that it does not show is deleted, it is left as it is on Windows and Linux: some systems would show all of it once more for the smaller number.

**Choosing the notice brings the window to the front and shows the channel.** The app does not leave a page with recovery codes for that, as they are shown only once.

**One sound in ten seconds at most.** What comes in between is shown without one. If the message with the sound was gone before the system got it, the next one has it. Whether there is a sound at all, and whether anything is shown at that time, is for the system and its do-not-disturb setting.

**The user says what notices show:** names and text, only how many messages there are, or nothing. The picker is beside the one for the language. Names and text are the default, as in other apps for chats: a notice that says only that there is something makes people open the app to see whether it matters. Who shares their screen has the second way.

**Each system is asked in the way that works for a program without an installer:**

- **Windows:** `Shell_NotifyIconW`. An icon is in the notification area while there is a notice, and Windows shows the notice as its own. It respects quiet hours. The icon comes back when the taskbar starts anew.
- **Linux:** `org.freedesktop.Notifications` over our own D-Bus, on threads of its own, so a desktop that does not answer holds nobody up. Nothing is told before the desktop said whether it takes markup, as a message could otherwise be taken for that. Each notice takes the place of the last one by its number. What the desktop hands over with the click lets the window come to the front: a token of `xdg-activation-v1` on Wayland, and the time of the click for `_NET_ACTIVE_WINDOW` on X11.
- **macOS:** the number at the Dock icon, which moves once. There is no text, as the system shows notices only for a bundle.

**What the user chose is kept in `settings.txt` in the app's folder:** the notices, and now also the language, which was forgotten with each start until now. It has a line for each, nothing private, and is there before anybody signs in. What the app does not understand in it counts as not chosen. It is written to a new file first, which then takes the old one's place. That has a thread of its own, as the one with the session may be waiting for a server, and the app waits up to two seconds for it when it closes.

## Alternatives

- **Toasts of the Windows Runtime.** They can have pictures and a field to answer in. They need an identity from an installer, and COM interfaces for all of it. That can come with Phase 6.
- **A notice for each message.** They would pile up, and each one would have to be taken back.
- **Only answers and mentions.** That is right for large servers. Here a community is small, and there are no mentions yet. A choice for each channel can come later.
- **No text unless the user asks for it.** That would be the most careful way. But most people would then have to look for the setting before notices are of use.

## Limits

- **The system sees what a notice shows, and may keep it unencrypted.** On Linux, other programs of the user on the same bus can read it too. Taking a notice back asks the system to remove it, which is not a promise. Whoever does not want that chooses the number only, or nothing.
- **What was missed for so long that the channel begins anew is not told** (ADR 0070): the app does not get those messages one by one.
- **An answer to an old message may be told as any other message:** of channels that are not shown, the app has only the last messages at hand (ADR 0077).
- **Of messages before the last 100, only the number is known.** It still counts those that were deleted.
- **On Windows, the window waits for the taskbar.** If that hangs, so does the app for a few seconds at each notice.
- **The app tells only while it runs.** Closing the window ends it.
- **It cannot tell a window behind another one from one beside it.** Whoever reads along beside another program is told too.
- **On macOS there is no text and no sound.** On Linux, some desktops make no sound for any notice, or show it without a way to choose it.

## How it was tested

- **The app, headless:** what a notice says of one message, of several, of very many and of an answer; when it goes, and what is left of it then; that only the first of many makes a sound; where it leads, and that it does not lead away from recovery codes; the three ways, in another language too, and for a notice that is there already; settings that are chosen while a server does not answer, right before the app closes; long names and texts, and files without a text.
- **The backend against a test server:** messages of others in channels that are shown and that are not, answers to the user, to others and to a message that is deleted, and the user's own messages from another device.
- **Windows:** the messages of the taskbar, a taskbar that starts anew, does not answer for a while, or both, and texts that are too long, without the real one. The real app with a real taskbar: its window was minimized, a message came, the icon was there, and it was gone once the window was back. Notifications were turned off in the settings of that computer, so the notice itself was not seen.
- **Linux, on X11 with Xvfb and on Wayland with sway:** a real window and a desktop of our own on a real D-Bus. The user chooses the notice, and it is closed with the window. The window asks to come to the front: on X11 the test sees that at the window manager, and on Wayland only that the request is sent, as sway does not know the token. Desktops without notifications, one that starts late while the message is deleted or the window closes, one that refuses, and one that never answers. Messages with markup. GNOME and KDE were not tried.
- **macOS:** the number at the Dock icon, in CI. Not tried by hand.
