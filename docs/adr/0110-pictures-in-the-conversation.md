# 0110. Pictures in the conversation

- Status: Accepted
- Date: 2026-12-27

## Context

Files can be sent and saved (ADR 0108), and PNG files can be decoded (ADR 0101). A screenshot is still only a name and a button until its reader saves it and opens it somewhere else. A picture should be seen where it was sent.

Whoever sends a picture decides what is in it. It can be made to take as much memory and time as possible, or not be a picture at all.

## Decision

**A file is taken for a picture if its name ends in `.png` and it has at most 16 MiB.** Whether it is one, its content decides. It keeps its line with the name, the size and the button to save it, and the picture stands below that. What turns out to be no picture, or is damaged or too large, stays a file, without a word about it: it can be saved as before.

**The app gets the pictures that are on the screen, and no others.** After each frame with a new view, the interface tells the backend which files in it can be pictures and are not here yet: the lowest one first when the newest message is in the view or right below it, and otherwise from the top down. That replaces what it said before, also when a page or another channel is there instead. So whoever scrolls past a hundred pictures does not wait for all of them, and one that is on its way goes on only if it is still wanted. The list builds a few rows beyond what is seen, and their pictures come too.

**One picture at a time, on a thread of its own,** with its own connection. Neither messages nor files that are being saved wait for it, and only one hostile file at a time can take memory.

**The first piece of the file says how large the picture is.** One with more than 16,777,216 pixels, twice a screen of 3840 × 2160, or with a side of more than 16,384, which the renderer does not take, is not got any further and never decoded. Below that, decoding takes at most 18 bytes for each pixel (ADR 0101), so 288 MiB in the worst case. The file itself can be in memory twice, which makes about 320 MiB in all. A usual screenshot takes about 8 bytes for each. All of that is free again once the picture is small.

**A picture is shown at most 360 × 240 logical pixels large, with its proportions,** and never larger than it is. Only a copy of at most 720 × 480 pixels stays, enough for screens where a logical pixel is two wide. When there are more than 64 MiB of copies, those that were not on the screen for the longest time go, and are got again when they are seen again. Those on the screen always stay. What is no picture counts 1 KiB, so that what the app remembers of such files does not grow for ever either. None of them are written to the disk.

**What the server does not give is asked for again once the connection is there again after a break,** or once the user gets into a channel, as they may have been out of the one with the picture. A picture that is on its way then goes on. If it fails after all, that may still be because of the break, and it is tried once more. Only the content of a file says that it is no picture, and then it is not asked for again. With new logs (ADR 0083) the numbers can be those of other files, so all pictures are forgotten.

**Assistive technology hears of a picture by the name of its file.** Nobody has described it, so there is nothing better to say.

**What is being read stays where it is when a picture above it appears.** The list kept the row at its top by that row's own top, although most of the row can be above the view. When such a row got a picture, everything below it moved. Now the list looks into the row that the view's top cuts, and keeps the first thing in it that is seen, such as a line of text or a button. What the row gets above that grows out of the view, and what it gets below, such as the choice of emoji, pushes the rest down.

**The scroll bar's column may stay empty.** The list took it for granted that rows get taller when they get narrower. A picture gets less tall. So there are heights at which the rows fit beside the bar but not without it, and the list then laid its rows out four times and could end up without a bar although it overflowed. Now the column stays in that case, without a bar in it.

## Alternatives

- **Small copies made by the server.** Less would be sent, but the server would have to decode what strangers send it, for everybody at once, and it holds the memory of all.
- **The size of the picture in the message.** The row would have its height at once. The server would have to look into files, or believe what the sender says.
- **Asking before a picture is got.** It would tell the server nothing new: a picture comes from the same server as the message, and never from an address that somebody else chose.

## Limits

- **Only PNG.** Photos are mostly JPEG, and stay files until there is a decoder.
- **There is no larger view.** Whoever wants to see all of it saves it.
- **The picture is got whole,** also when a small copy would do. In a channel that somebody fills with files of 16 MB, everyone who looks at it gets those on the screen.
- **What is below a picture that appears within the view moves down,** unless the view is at the end. The list knows the sizes of pictures only once they are here.
- **A picture that cannot be got holds up the others for some seconds,** as each piece is tried three times, and for up to some minutes if the server does not answer at all, or asks to wait.
- **Now and then a picture is got twice,** if the user scrolls just as it comes.
- **One's own message shows its pictures only once it is sent.**
- **Pictures are got again after each start,** as they are not kept on the disk.

## How it was tested

- **The backend against a test server:** pictures that are small, wide, high, 2,000 × 1, damaged, and no pictures at all; two that say they are too large, of which only the first piece is asked for; a wish that changes while one is on its way; a break; other logs in between.
- **The app, headless:** what is asked for and in which order, also when the user only scrolls, how large pictures are, which ones go when there are too many, that nothing is asked for behind a page, in another channel and while signing out, and what happens after a break, with new logs and when the user comes back into a channel.
- **The list, headless:** a row that the view's top cuts and that grows and shrinks above and below that, and a row that fits only beside the scroll bar.
- **The real app on Windows** against a test server: two pictures were chosen in the system's dialog, sent and shown, one of them with transparent parts. UI Automation saw both with their names.
- **Not tried by hand:** macOS and Linux.
