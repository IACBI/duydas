# 0106. Files in messages: in the database, piece by piece

- Status: Accepted
- Date: 2026-12-27

## Context

People want to send pictures, documents and logs. A file is longer than anything that the server handled so far: a message has at most 16 KiB, a request 4 KiB. It has to get there over a connection that breaks now and then, without the server keeping whole files in memory, and nobody may get one from a channel that they are not in.

This is about the server and the protocol. How the app sends, shows and saves files is decided on its own.

## Decision

**Files are in PostgreSQL, like the messages.** So there is still one thing to back up, to restore and to protect, and one transaction puts a message and its files there or takes them away. A folder beside the database would be faster to read, but after a crash or a restored backup the two would not fit together, and the server would have to clean up what one has and the other does not. An object store such as S3 is one more service to run for something that a small community has in one place. The table that says what files there are and the one with their content are separate, so the content can go elsewhere later without the protocol changing.

**A file is sent in pieces of 256 KiB, one after the other**, each in a request of its own and written at once. Whatever breaks, at most one piece has to go again.

1. `POST /v1/files` with a name, a length and an `upload_id` that the app made up. The answer has the file's number and how many of its pieces are there. The same `upload_id` again gives the same file, so an app whose answer was lost, or that was closed, goes on where it was. That holds once the file is in a message too: the app may not have heard that the message arrived.
2. `PUT /v1/files/{id}/pieces/{number}`, in order. One that is there already is answered as if it were new. Each has to be as long as the length says, and only the last one is shorter.
3. A message names up to 10 files in its `files`. They have to be the author's, whole, and in no other message, or nothing is written. With files, a message needs no text.
4. `GET` on the same path gives a piece to whoever is in the channel of the message. Before the message is written, only its author gets it.

The pieces are the only bodies that are not Protobuf. They are `application/octet-stream` in both directions, and the server adds `X-Content-Type-Options: nosniff`, so that no browser that someone leads there shows one as a page.

**The name is only a name.** It has up to 255 bytes, and no slashes, line breaks or signs that turn the direction of writing, with which `gpj.exe` can look like `exe.jpg`. The server never uses it for anything, and says nothing about what is in a file: it does not look.

**There is a permission for it, `attach-files`.** The role `everyone` gets it with the update if it may write. It is asked for when an upload begins, with each piece, and once more when the message is written. Whoever is in no channel cannot upload, as there is nobody to send it to: otherwise anyone who can sign up could take all the room.

**The operator decides how much room there is**: `DUYDAS_LARGEST_FILE_MB` (25, and 0 for no files) and `DUYDAS_ALL_FILES_MB` (10240, so 10 GiB). What counts is the length that was announced, so many uploads that begin together cannot take more than there is. Each file counts as at least 4 KiB, or empty ones could go on without an end. How much is taken is in a row of its own, which every new upload locks for a moment, so nothing has to be added up. The app learns the largest file when it connects.

**Deleting a message takes its files at once.** Their names are overwritten, and nobody gets a piece from then on, in the same transaction. The content goes after that, 16 MiB each second, as deleting a gigabyte at once would hold up everything else. An upload ends the same way if

- no piece came to it for a day, or not even the first one for an hour. Asking for it does not make it last longer;
- the author gives it up with `DELETE /v1/files/{id}`, or is banned or taken out of everything;
- it is longer than what the server takes since its last start;
- a backup was restored. The upload went on after that, and the backup need not have its pieces.

A user can have 20 files that are in no message.

**Only 64 pieces are in memory on their way in**, 8 from one address. More are asked to come again a second later. This counts from the head of the request on. On the way out, the limit for answers that a client does not take holds, as for every other answer (ADR 0071).

**The generator of the protocol's types can import now.** Messages in the history have the same files as those that come at the gateway, and that type should be written once. A schema can import one other from a fixed list. The names of both must differ.

## Limits

- **The database gets larger**, with its write-ahead log and its backups. Whoever wants small backups can leave out the content, with `--exclude-table-data=file_pieces`. After restoring such a backup the names are there, the files cannot be opened, and they take no room.
- **One user can fill the room** if they may send files and nobody stops them: at 25 MB for each, 410 files in messages are 10 GiB. Then nobody can send files until some are deleted. Messages go on. There is no limit for each user yet. Uploads that are not sent take up to 500 MB for each user and go when the user is banned.
- **Whoever has 8 networks can keep others from uploading** by sending 64 pieces very slowly, even without an account, as the token is looked at once the piece is there. With IPv6, that is one line at home: a network here is a /64, and many providers give out 256 of them. Everything else goes on.
- **A session sends and gets some 5 MB a second** after the first 100 pieces, as it may ask 20 times a second.
- **The server looks for nothing in files**, neither viruses nor where a photo was taken.
- **What was deleted stays in backups**, and for a while in the files of the database, as with text (ADR 0091).
- An app from before this shows a message that has only files as an empty one. What such an app stored stays so after its update, until the channel is loaded anew. Nothing has been released yet.
- **Uploads end whenever the server takes the database for a restored one**, also in the cases in which nothing else is lost by that (ADR 0083). Files that were not sent yet have to be uploaded again.

## How it was tested

- **Against PostgreSQL 15 and 19**: pieces out of order, twice, too long and too short; uploads that go on, end, are given up, or are someone else's; the room that is taken, after everything that gives some back; who gets a piece before and after the message, when they leave the channel, and when it is deleted. Four that take the last room at the same time: one gets it, 20 times out of 20. Two messages that want the same files at once: one has them.
- **Over HTTPS and at the gateway**: the whole way with a file of two pieces, bodies that are too long, and each refusal. Both sides get a message with its files, whether it comes at once or is read from the log.
- **Measured** with PostgreSQL 19 in Docker on the development machine, which was busy with other things: writing a piece takes 7 ms (median), and reading one 2 to 3 ms. Writing a message takes 7 ms alone. While four people upload 85 to 100 MB a second together, far more than the limits let them, it takes 8 to 9 ms, and 20 to 38 ms at the 99th percentile (`examples/files.rs`).
