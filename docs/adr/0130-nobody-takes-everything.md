# 0130. Nobody takes everything

- Status: Accepted
- Date: 2026-12-31

## Context

The whole project was read again, part by part, by reviewers who did not know of each other's findings. Tests or measurements had to show what they claimed. No way was found to get around a sign-in or a role, or to crash the server from outside. What was found has one thing in common: one side could take as much as it wanted of something that others need too, or something ended before it was finished.

- One address could have all 16,384 connections of a server without signing in. An unknown path gets its answer before any limit counts, and keeps the connection for 75 seconds. Two reviewers found this independently.
- A server could send updates faster than the app writes them to the disk. In a test, 80 MB of them waited in memory after a quarter of a second.
- Someone who spoke for about 11 minutes while they were not allowed to was not heard after they were allowed to again. The numbers of their packets were too far from the last one that the others had.
- The app kept up to 2,048 shaped texts, however long each was. Every key typed into a draft makes another one with all of it. A draft of 300 characters came to 122 MiB after 1,000 keys, and one of 16,000 to 2.2 GiB.
- An emoji and then thousands of zero-width joiners in one message kept the window from answering for 0.3 seconds, and a screen full of them for 6. The rules of the emoji font looked from each joiner over all the others.
- A message that was written just before the window closed could be lost.

## Decision

**One address may have an eighth of the connections,** which is 2,048 unless the system allows fewer. A whole community can be behind one address, so it is not a small number. An IPv6 address counts as its /64, as for the other limits (ADR 0071). (Since [ADR 0132](0132-a-last-look-at-everything.md), the larger networks around it count too.) With `DUYDAS_BEHIND_PROXY=yes` there is no such limit, because all connections have the address of the proxy then. The guide for the proxy has a limit for it, which is weaker: nginx counts each IPv6 address by itself.

**At most 512 updates wait in the app.** Then the thread of the gateway reads no more, and TCP holds the server back. Signing out and closing the app end that wait. At most 128 pieces of news wait for the window, and the thread with the session waits then. Without that, the updates would only pile up one step later: news of a call or of a channel that is gone are not written to the disk. A call has at most 1,000 people for the app, and all calls together 10,000, whatever the server says of its own limit. A message has at most ten files for it, as for the server, and 100 different reactions, a user has at most 10,000 channels, and names have at most 1 KiB: a server could otherwise fill the memory with few bytes, since a file that says nothing has two of them on the way and forty in memory. The app also trims all channels together after every 50,000 messages or 64 MiB of text that came. A single channel is trimmed at every hundredth event, and thousands of channels with fewer would otherwise keep all of theirs.

**The caches for text hold 128 KiB of text each,** beside what is on the screen. The number of entries stays limited too, as short texts have a cost of their own.

**A rule of a font passes over at most 32 joiners and the like at a time.** Text has one or two in a row. HarfBuzz has no such limit, so text with more of them can look different there.

**Whoever has said 20,000 packets that nobody heard gets a new place in the call** once they may speak again. SRTP cannot tell a jump of more than 32,768 from an old packet, and the server does not know of those that got lost before it. The app joins again by itself, as after a lost connection, and has new keys and numbers from the beginning.

**The app ends once everything is done that was asked for before,** and after two seconds in any case. A sign-in that waits for a server is given up.

**A file's name is shown without the characters that a server has to refuse.** One that does not could make `invoicefdp.exe` look like a PDF. The name of the saved file was right before.

## Alternatives

- **A limit for requests to unknown paths.** It would leave the other ways to keep a connection open.
- **Counting by the address that the proxy sends.** It comes with a request, and the connection is there before it.
- **Less work allowed for each run of text.** It would have to be an eighth of what it is to help. Hebrew with vowel points needs more than half of that, and nobody knows it for all fonts of Linux and macOS.
- **Passing silence on for those who may not speak,** so that the numbers go on. Every listener would get packets for nothing.
- **Dropping updates when too many wait.** The app would have to ask for them again, which is more work for both.

## Consequences

- `examples/load.rs` with its 10,000 clients needs several addresses, or a server that believes it is behind a proxy.
- Someone with many addresses can still take all connections. [ADR 0131](0131-strangers-give-way.md) changes that.
- While the window does not answer, the app does not read from the server either. If that takes long, the server closes the connection, and the app connects again.
