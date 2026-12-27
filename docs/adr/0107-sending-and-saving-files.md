# 0107. Sending and saving files in the client

- Status: Accepted
- Date: 2026-12-27

## Context

The server takes files piece by piece (ADR 0106). The client has to send them over a connection that breaks, also after the app was closed in between, and has to save what others sent. What comes from others can have any name and any content.

This is about the client's library. How files are chosen, shown and opened in the app comes on its own.

## Decision

**Files belong to a message in the outbox** (ADR 0076). The message is written down with the path, the length and the time of the last change of each of its files, and is sent once the server has all of them. The app does not copy them: a copy of a video takes as much room again, and nobody would know that it is there.

- Before each piece is sent, and before the file is opened, the length and the time have to be the same as when the user chose it. Otherwise half of one version and half of another would arrive. The message is then refused as `FILE_GONE`. If the user wants to send it again, the files are taken as they are by then.
- Until its files are there, a message does not hold up those behind it, also in the same channel. So it can arrive after something that was written later. Otherwise nobody could write while a large file is on its way.
- If the user takes the message back, or sends a file anew that was changed, the client tells the server that what it has is not needed. What it cannot tell, such as after a restart, the server deletes after a day.
- The server has at most 20 files of a user that are in no message. If there are more in the outbox, they wait until those before them are sent.
- If the server does not know an upload any more, such as after a restored backup, it begins anew by itself once. After that the user decides.

**Uploading has a connection of its own**, and so has each file that is saved. Both block, so the app gives each a thread. They use the session's token, which a thread of its own gets from the session, so a stop does not wait for that. Reading a channel, writing and the gateway go on meanwhile. One file goes after the other, as several at once are no faster over one line.

**A piece has two minutes**, where other requests have to be answered sooner: 256 KiB take that long at some 20 kbit/s. After a failure the next try comes after 1 second, then after 2 and so on. It begins at 1 second again as soon as a piece gets through. An upload is tried for as long as the app runs. Saving is given up after six tries for the same piece, with at most a minute in between, whatever the server wants: somebody waits for it.

**A file is saved under a name that says that it is not whole**, with `.part` at its end, and gets its own once all of it is there. If anything goes wrong, it is deleted. No file that is there is ever written over: `a.txt` becomes `a (1).txt`. The name is taken first with an empty file that must not exist before, so two that are saved at the same time do not meet either. On Windows, a virus scanner that looks at the new file can keep it from being renamed, so that is tried for two seconds.

**The name is made harmless on the device that saves the file**, whatever the server let through, as the server need not be a good one:

- it has no slashes, no colon, which on Windows begins another stream of the same file, no other signs that Windows does not allow, no control characters and none that turn the direction of writing;
- it does not begin with a dot, which would hide it, and does not end with a dot or a space, which Windows leaves out;
- it is none of Windows' devices, such as `CON` or `LPT1.txt`;
- it does not end with something that Windows acts on as soon as it shows the folder, such as `.lnk`, `.url` or `.scf`. Such a file gets `.download` at its end.

It is shortened to 200 bytes before any of this, as what is cut off could have kept the rest harmless: `a.lnk.` and 50 more letters. It is the same on all systems, as files are passed on.

**The system hears that the file came from someone else.** Windows asks before it runs one with the stream `Zone.Identifier`, and Office does not run its macros. On macOS the quarantine properties do the same. Linux has nothing of the kind, but does not run a file until the user allows it. On a disk that cannot keep this, the file is saved all the same.

Files go to the folder that the system has for downloads: `SHGetKnownFolderPath` on Windows, `~/Downloads` on macOS, and `XDG_DOWNLOAD_DIR` in `user-dirs.dirs` elsewhere.

## Limits

- **Paths have to be text.** A file on Linux whose name is no UTF-8 cannot be sent.
- **A change that keeps both length and time is not seen.** Hardly any program does that.
- **If the app ends while it saves, the `.part` stays**, and in the worst moment an empty file with the real name. Nobody deletes something in the user's folder later on.
- **If saving breaks off, the next time begins at the start.** For the largest file that a server takes at first, 25 MB, that is acceptable.
- **The path of a file that is still to be sent is in the client's cache**, encrypted like everything in it (ADR 0077).

## How it was tested

- **With a server that does what the test says**: files of no, one and several pieces; a connection that breaks after the server has a piece but before the client hears of it; an app that ends in between; a file that is changed, gone, or written anew with the same content; a message that is taken back during the upload; an upload that the server loses once and twice; each refusal; a token that runs out; a session that ends; a stop while it waits, also for a new token; more files than the server takes at once.
- **Saving**: names that are there as a file or a folder, 300 files of the same name from six threads, some of which break off, names that are harmful only once they are shortened, pieces of the wrong length or kind, a server that fails five and six times, a folder that cannot be written. Nothing is left over in any of these cases.
- **With the real server and PostgreSQL**: three files in one message, with the connection cut three times during the upload. The message arrived once, and what was saved was the same.
- **The mark** is read back from Windows' stream, and on macOS with `xattr`, which runs in CI only.
