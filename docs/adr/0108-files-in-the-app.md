# 0108. Files in the app: choosing, sending and saving them

- Status: Accepted
- Date: 2026-12-27

## Context

The client's library sends files with a message and saves those of others (ADR 0107). The app has to let the user choose files, show how far they are, and get the user to a file that is saved. Which files there are is for the system's own dialog to show: it knows the user's folders, their cloud storage and what they used last, and every user knows it already.

## Decision

**The system's dialog is a request of the window** (`Context::choose_files` in `duydas-sys`), with an event for what came of it. The window goes on meanwhile, so messages still arrive. One dialog is open at a time. There are three outcomes: files, none as the user changed their mind, and no dialog at all, which the app says.

- **Windows:** `IFileOpenDialog`. It has a loop of its own, so it begins from a message of the window and not from the handler, which would otherwise be entered twice. Only files that have a path can be chosen.
- **macOS:** `NSOpenPanel` as a sheet on the window. Its title is not shown there, so it is the sheet's message.
- **Linux:** the desktop's portal over D-Bus (`org.freedesktop.portal.FileChooser`), on a thread of its own. It needs no toolkit in this process, and also works for an app in a sandbox. On X11 the dialog belongs to the window. On Wayland it is a window of its own, as the other needs an extension that is not there everywhere.

**A saved file is shown in its folder and never opened.** Opening it would run whatever came from someone else with one click. The system's file manager does that when the user wants it, and asks before (ADR 0107). It is `SHOpenFolderAndSelectItems` on Windows, `NSWorkspace` on macOS, and `org.freedesktop.FileManager1` on Linux, or `xdg-open` with the folder where no file manager answers.

**Chosen files belong to the channel, like the draft.** They stand above the field with their size and a button that takes them back, and go with the next message, which then needs no text. Someone who goes to another channel finds them again when they come back. The files are looked at on a thread of their own, as they may be on a device that takes its time, and a message waits up to ten seconds for them, so that they go with the one they are meant for. Many files scroll in a small area, so the messages and the field keep their room. What cannot go is said at once, one line for each reason: a folder, a file that cannot be read, one that is longer than the server takes, and more than ten. The button is there only for those whose roles let them write and send files, on a server that takes some. The server checks both anyway.

**In a message, each file has one button**, whose meaning changes with what became of the file: Save, Stop, Show in folder. It stays in the same place, so someone who uses the keyboard does not lose it. The second click of a double click would do the next thing at once, so it counts only half a second after the button changed. What a screen reader calls the button has the name of the file.

- Files are saved one after the other, in the order in which the user asked.
- Which files are saved is known until the session or the app ends, or the logs of the server are others (ADR 0083), as the number may be that of another file then.
- The files of a message that is sent have one progress together. What the outbox tells of it is put together until the thread with the session gets to it, and of a file that is saved the interface hears after each hundredth, so a fast line does not flood it.

**A message without text is called by its first file**, wherever its beginning is said: in answers, in what a screen reader calls its buttons, and where it says that a message was refused.

**Sizes are in units of 1024 bytes, called KB, MB and GB**, as in Windows' Explorer and in what the operator sets. macOS and most Linux desktops count in 1000, so they show a somewhat larger number for the same file. That is less confusing than two users in one channel who see different sizes.

## Limits

- **Files cannot be dropped on the window or pasted yet**, and pictures are not shown in the conversation. Both come on their own.
- **On Linux without a portal there is no dialog.** GNOME, KDE and most other desktops bring one.
- **On Wayland the dialog can get behind the window.** The button does nothing more while it is open, but the files go where it was pressed last.
- **Whatever the dialog gives without a path is left out** without a word, as something on a web server. The dialogs are asked for files of this device.
- **Someone may save the same file twice**, after a restart of the app. The second gets another name.

## How it was tested

- **The interface, headless**, in every language, at the smallest and the largest size of the tests: choosing, sending without text, and ten files with long names. In English at the smallest size: taking back, files that cannot go or came back, a message that waits for its files, another channel in between, a channel that is gone, saving with mouse and keyboard, stopping, each failure.
- **The part behind it with a server in the test**: two files that arrive as they were sent, progress that only grows, saving one after the other, stopping one that is on its way and one that has not begun, other logs in between, and each refusal of the server.
- **The dialogs**: on Windows the real one, with files, without, and with the window closed while it is open; on macOS the real sheet; on Linux a portal and a file manager in the test, on a real bus. The first two run in CI.
- **By hand on Windows 11**, with the running app and the server of the tests: two files were chosen in the system's dialog and sent, and one of them was saved, with the mark that it came from someone else.
- **Not tried**: the real portals of GNOME and KDE, and the app on a Mac by hand.
