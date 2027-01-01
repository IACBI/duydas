# 0132. A last look at everything

- Status: Accepted
- Date: 2027-01-01

## Context

The whole project was read once more, for security, speed and what nobody needs. Nothing was found that lets anyone in or brings the server down, but some things could be tighter.

- One line with IPv6 often has 256 networks of 64 bits, and some have 65,536. Each counted as an address of its own, so whoever wanted to fill a server needed only one line (ADR 0130).
- The name of a channel or a role could have characters that turn the direction of the text around, or that end the line. Files' names could not.
- Ten people who may invite can make a thousand invites, each for a hundred channels. The app could not read a list that long, so an administrator could only take them back on the command line.
- Windows looks for some of its own libraries beside the program first. Somebody could put one there, as into the folder with downloads.
- When the database refused something, such as for a full disk, the user heard that the server had a problem, and its operator heard nothing.
- A channel of very long messages took up to half a second to open. Rows that were not measured yet counted as two lines high, so the list laid out 15 to 20 of them where one or two fill the view.
- A channel that stays open gets longer all the time, and every new message looked up each row again.

## Decision

**IPv6 networks of 56 and 48 bits count too.** The first may have a quarter of all connections, and the second half of them. They are twice and four times what an address may have, and so is how fast they may make new ones. Some hosts and mobile networks give each customer only 64 bits, so many people can share a larger network. IPv4 has no such step, since few lines have more than one address. The other limits still count 64 bits: they are for each name or session too, or only make somebody wait.

**Names of channels and roles may not have such characters either.** The check is the same. Joiners are still allowed, as emoji and some languages need them. A name that is there already stays, also when something else about the role is changed. The name of a device is only seen by the user who has it, so it has no such rule.

**The app reads 16 MiB of invites, and up to 10,000 of them.** An empty one takes two bytes on the way and far more in memory. More than 50 have a list that scrolls by itself in the page, as each move of the pointer took 52 ms with a thousand, and now takes less than one. Fewer are all on the page, which then has one scroll bar. A limit for all users together would let one of them keep the others from inviting.

**The Windows programs get Windows' libraries only from its own directory.** Microsoft's linker, which the releases are made with, writes that into the program (`/DEPENDENTLOADFLAG`), and libraries that are loaded later were looked for only there before. With a file called `bcrypt.dll` beside it, a program did not start before, and does now.

**What the database could not do is in the server's log,** at most once an hour for each class of error, so that a search that takes too long does not hide a full disk. So is a password that could not be hashed, and that requests were refused because too many wait. Where the text of an error could quote what somebody sent, only its code is there. That a name is taken already is no failure.

**The list lays out one row at a time,** from the one that the view is aimed at, and looks after each what is still in reach. A page, a click beside the thumb or a turn of the wheel goes on from a row that was laid out, and those on the way are laid out too, so nothing is passed unseen because it was taller than the guess. That holds up to three views at once: whoever goes further is not reading. The rows that are unchanged at its beginning are not looked up again. Each new message still takes longer the more there are, but far less. [The numbers](../performance.md#baseline-long-messages-and-long-lists-2027-01-01): a channel of the longest messages opens in 44 to 67 ms instead of 334 to 383.

## Alternatives

- **Counting only 48 bits.** A mobile network would be one address then.
- **A list of invites in pages.** It is worth it once somebody has so many.
- **A higher guess for the height of a row.** It would be wrong for short messages, which most are.

## Consequences

- A channel that stays open for days still takes more and more memory: 295 MB after 432,000 messages, which is five a second for a day. The next channel that is shown gives it back (ADR 0077).
- With thousands of channels for one user, each key takes as long as the whole list of them: 9 ms for the 1,000 that the server allows, but 144 for the 10,000 that the app accepts.
- Somebody with several lines, or with machines in many networks, can still get most of the free places (ADR 0131).
