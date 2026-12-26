# 0078. Fields for secrets: dots, and nothing that leaves the field

- Status: Accepted
- Date: 2026-12-25

## Context

Signing in needs a field for a password. The toolkit's text field (ADR 0032) shows what it holds, copies it, hands it to the input method, tells it to screen readers and keeps each deletion for undo. A password must not go any of those ways, and the system has to know that the field holds one: screen readers then say so, and leave out the echo of what is typed.

## Decision

**The content is secret, not the widget.** `Content::secret()` makes a text that stays secret wherever it is shown, so a view cannot forget to say so. `text_input` and `text_editor` then make a field for a secret, on one line. Such a content:

- keeps no undo history, which would hold what was deleted;
- prints nothing but that it is secret, in debug output;
- is wiped from memory when it changes and when it is dropped. A change makes a new string of its exact length, as one that grows leaves copies behind.

**A dot for each character.** A character is what the user sees as one: a letter with its accents, a whole emoji. The caret, the selection and clicks work on the dots, and are translated to places in the text.

**It can be revealed.** The view may offer to show the text itself (`reveal`): people who can check a long password make fewer mistakes with it. Screen readers get the text then as well, as from any other field: who has it shown wants to hear it. What follows holds all the same, but for the dots.

**Nothing leaves the field.**

- Copy and cut do nothing, also while the text is shown. Paste works, as password managers need it. Line breaks in what is pasted are left out, as one is often copied along with a password; a plain field makes spaces of them.
- No input method takes part: it would show the text in a window of its own, and learn it. Dead keys still work, and Compose does on Linux. Text that a system gives only through its input method, as a palette of symbols may, does not arrive.
- Screen readers get the dots, and hear that the field is for a password: `IsPassword` in UI Automation, `ATSPI_ROLE_PASSWORD_TEXT`, and the subrole `AXSecureTextField`. They can put a new text in its place, but on Linux they cannot insert into it or delete from it: the bridge makes such edits from the text that it knows, and that is the dots.
- Among dots, the keys and clicks that go by words take all of the text. Stopping at the words would tell where the spaces are.

## Consequences

- The number of characters shows, as it does in the fields of all three systems.
- Wiping covers the text the content holds. What is typed or pasted also passes through the events and messages of the toolkit, the system's own queue and, for a paste, the clipboard, and none of those copies are wiped. While the text is revealed, the cache of laid-out text and the tree for screen readers hold it too. Both drop it with the next layout after it is hidden, but do not wipe it.
- On macOS, AppKit composes dead keys only together with an input method. So in such a field the backend asks the keyboard's layout itself (`UCKeyTranslate`), and only for a dead key and the key after it: programs that type for the user, such as password managers, may send any text with any key code. Nothing on the screen shows an accent that waits. So Backspace and Escape take it back, and whatever else ends the wait types it alone first: a key such as Enter or an arrow, a shortcut, a click, another layout, or another window. Only when the app itself moves the focus is the accent dropped, so that no other field gets a part of a password.
- On macOS, **secure event input** is on while such a field has the focus and the window has the keyboard, so programs that listen to the keyboard do not get the keys. It does not stop what is below that, such as a keyboard's driver. Programs that the user wants to have the keys do not get them either, such as one that expands abbreviations. That is so in every password field there. The system counts how often it was turned on, so it is turned off as soon as the focus goes elsewhere, and with the window.
- Neither was tried by hand on a Mac. CI plays key events to the window there with the French layout, and asks the system whether the input is secure. What AppKit makes of a real key press was not seen.
- An app that needs the text of a secret, to send it, has it from `Content::text`, and has to wipe the copies it makes.
