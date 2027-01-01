# 0077. The cache on the device: encrypted, and gone when the session ends

- Status: Accepted
- Date: 2026-12-24

## Context

After a start the app should show the channels and their last messages at once, also without the network. The gateway sends only what is missing if the client knows where it was (ADR 0075), and what was not sent yet must not be lost when the app ends (ADR 0076).

ADR 0008 wanted SQLite for that, by the `rusqlite` crate. ADR 0021 came after it: nothing but Opus and cryptography comes from outside. It also left open what happens when someone signs out, and whether the cache is encrypted.

## Decision

`duydas_client::cache::Cache` has the channels, the last messages of each, and the unsent messages in memory. Whatever changes them also goes into one file, encrypted. There is no database: the client reads everything at the start and then only adds, and it searches nothing yet.

### What becomes of it

| When | What happens |
|---|---|
| The app starts | The cache is there before the server is asked. The gateway goes on from its positions. |
| The user signs out, or the server ended the session | The key is deleted with the session, and then the files. |
| The system does not let the files be deleted | The file is emptied, if that goes, and nobody can read it without the key. `Cache::sweep` deletes it once there is another session. |
| The store never took the key | Nothing is written to the disk. The cache is in memory, as the session is (ADR 0074). |
| Something cannot be written, such as when the disk is full | The file is emptied and deleted, and the cache goes on in memory. A file that is not up to date would have the next start send what the user has taken back. |
| Only the file cannot be written anew | It goes on as it is, and is written anew later. |

**The key belongs to the session.** It is 32 random bytes that are made when someone signs in, and is saved in the same entry as the refresh token. A copy of the file in a backup cannot be read any more once that entry is gone. If the system does not let it be deleted at the end of the session, the app can try once more, and the next start does.

If only a later change of the session cannot be saved, the entry is still there, and so is the key. Only the cache of the session that is signed in deletes what others left behind. An app that could not read its session has no cache, so it cannot take its own for one of those.

Signing out also drops what was not sent. The app has to ask before that.

### The file

- **Records are added at the end.** Each says what changed: the list of channels, messages of one channel, or messages to be sent. All of them in their order give what is in memory, and maybe older messages that the memory dropped. They are messages of protobuf like those of the protocol (ADR 0066), from `proto/duydas/device/record.proto`, so later versions can read them.
- **Each record is sealed with AES-256-GCM.** Each file has a key of its own, made from the session's by HMAC-SHA-256 with a random number that is in the file. The nonce has eight bytes that are random for each time that the file was opened, and the record's place. So none comes twice, also if a crash lost the last records. Each record is bound to the tag of the one before it. So none can be changed, moved, left out or put in from another copy of the file. Only the last ones can be missing.
- **What cannot be read ends it.** A crash may leave half a record behind. Everything before it counts, and what comes after it is cut off. The server has what is missing, and it knows an unsent message by its `send_id` if it was written already. A file that is written anew has the unsent messages first, as nobody else has those. Each piece of a channel says how far it goes, so a file that ends between two pieces leaves no gap.
- **Unsent messages are on the disk when `keep_unsent` returns.** All changes of one call are in one record, so none is missing in between. Messages of others are only given to the system: if the computer loses power, the server sends them again.
- **It is written anew when it has twice what is needed, and 1 MiB more.** That goes into a new file, which then takes the place of the old one.

### How much is kept

The last 500 messages of each channel, 50,000 of all channels together, and 64 MiB of text. It is looked at from time to time, so there may be somewhat more in between. A channel that the user looks at has more: all that was loaded, and of those that came while they do at least the last 20,000, or 32 MiB of text ([ADR 0133](0133-an-open-channel-has-an-end.md)). What is older comes from the server again.

A channel's messages have no gap. If the gateway cannot give all that is missing, the channel begins anew from there, and the app asks for older ones as the user scrolls.

An event that this version does not know is left out, also in older messages from the server, and the file notes which version did that. Another version loads the channel anew.

### Where it is

`%LOCALAPPDATA%\Duydaş` on Windows, `~/Library/Application Support/Duydaş` on macOS, and `$XDG_DATA_HOME/duydas` or `~/.local/share/duydas` elsewhere. It is not the folder for caches, as systems clean that up, and unsent messages are nowhere else. Each session has a folder in it, whose name comes from the key and tells nothing. On Linux and macOS, only the user can read it.

A lock keeps a second app from it, also after the file could not be written. As both would have the same session, that is also how the app notices that it runs already. Another lock, for the folder of all sessions, is held only while one is opened or deleted.

This replaces ADR 0008, and what ADR 0003 says of SQLite.

## Limits

- **Other programs of the same user can read it if they get the key**, as with the token (ADR 0074).
- **The length and the times of the file are not hidden.** They tell roughly how much was written, and when.
- **Everything is in memory**, so the limits above are also those of the memory, but for the channel that the user looks at.
- **An older copy of the whole file is taken for the last one.** Whoever can put one there could have a message that the user took back sent again. They could change the app as well.
- **There is no search yet.** Phase 3 has it, and may need an index.
- **End-to-end encrypted messages** (Phase 5) need a decision of their own.

## Alternatives considered

- **SQLite.** It would be a large library in C from outside for something that is read whole and only added to, and it has no encryption of its own.
- **A file that is not encrypted.** Signing out could not take back what backups have, nor what a disk keeps of deleted files.
- **Asking the server for everything at each start.** Nothing would be there without the network, and unsent messages would be lost.

## How it was tested

- **29 tests of the cache alone**, one of them only on Windows. In one, 6,000 random steps with many ends of the app in between have to give the same from the file as from memory, without a gap. In two others, files are cut off and damaged at many places. In others, another program keeps the file from being replaced, or there is no place for a second one. No test cuts the power: that what has to last is on the disk is not tested.
- **An independent review** found that damage in the middle of a file could leave a gap that nobody would notice, and that one failure of the system's store for secrets could cost the unsent messages. Both are corrected.
- **Against the real server on PostgreSQL 15 and 19.** The app ends with an unsent message, someone else writes one, and the next start gets only what is new and sends the message. Signing out leaves nothing but the lock of the folder.
- **Speed**, measured once in a release build on Windows, on a desktop with an SSD: a cache with 50,000 messages of 100 bytes takes 7.2 MB and is open after 75 to 90 ms. `keep_unsent` took 2 ms, and 4 ms at worst.
