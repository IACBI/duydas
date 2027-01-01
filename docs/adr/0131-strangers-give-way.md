# 0131. Strangers give way, and what else was left

- Status: Accepted
- Date: 2027-01-01

## Context

ADR 0130 left some things open, and two more reviewers read the project after it. What they said was checked against the code, and what was right is fixed here.

- Someone with many addresses could take all connections of a server without signing in, and keep everybody else out.
- The app kept the last message of each channel, however long it was. A server with thousands of channels could fill the memory with one in each.
- A server could fill the app's memory in three more ways. It could ask with pings and take the answers so slowly that what was sent never left the buffer. It could do the same where voice goes through a WebSocket, where nothing limited the answers. And it could tell of the deletion of old messages without an end, which the app remembers until it has asked for them.
- A voice WebSocket that was dead was not noticed if its last byte was a part of a frame.
- The server keeps 20 files of a user that are in no message yet. Three messages with ten files each, all interrupted, could take all the places, and none of them could ever go.
- The Windows programs needed `VCRUNTIME140.dll`, which is not part of Windows.
- Nobody had made a call over the internet. The first ones over a simulated one showed that a call stayed up to a second behind for long after the network was gone for a moment.

## Decision

**Once seven eighths of the connections are taken, the oldest strangers are closed for new ones.** A stranger is a connection that has shown neither a token for the gateway nor a ticket for voice on its way to a WebSocket. Whoever fills the server closes their own connections this way. Someone who signs in needs a connection for a moment, and then is no stranger. This also holds behind a proxy.

- The last sixteenth that came stays, whatever it does. Otherwise a server that is full of people who are signed in would close everyone who comes, although there is room. If not even one place is left, only the very last one stays, and a connection closes after the answer to its request.
- Those that only wait go first, then those whose request is still coming. One is left alone while a request of it is being done, or while it takes a long answer, as a file is. Many short ones that nobody reads do not count, and neither does a peer that does not close its end. The app expects at any time that an idle connection is closed.
- Some more are closed than is needed, so that it is not done for each connection that comes.

**An address may make 2,048 new connections at once, and then one every 50 ms,** unless there is a proxy. Each costs a handshake, and closing the old ones would otherwise cost whoever makes them nothing.

**No message is kept because it is the last one.** The app asks for it again when somebody opens the channel. Names, reactions and files count for the 64 MiB too.

**What a server can make the app keep has a limit:** 64 KiB of answers for voice, and 1,000 deletions. The channel with the most of them forgets its own, and the next page that comes for it is asked for once more, as for reactions.

**The files of one message go up before those of the next.** A message without files does not wait for them, and neither does one behind a message that gets no further after four attempts. If parts of several messages have all the places nevertheless, as after they were refused and are tried again, the last one gives its places up and begins anew later.

**After an outage, a call goes on from now.** A network often keeps what it cannot deliver, and then delivers it all at once. The jitter buffer took the first of these packets for someone who goes on after a pause, and played the last second of them. Everybody was a second behind then, and that went down by one frame a second, unless somebody paused.

- If more than 300 ms come at once in the first second after the buffer started, it goes on from the last of them. A network that always delivers a quarter of a second at once does not count as one.
- After a shorter stall the delay still covers another one like it for five seconds. Then it comes down faster, the further it is above what is needed.

**The C runtime is linked into the Windows programs.** They grow by about 200 KB.

**CI makes calls over an internet of its own.** Two homes with the same private addresses are behind NAT, the real server is between them, and `tc netem` delays and loses what goes over the lines. The clients are the app's, but for the sound card.

## Measured

Each call lasted a minute, in a container on Linux 6.6. The time is from when something is said until the speakers play it, without what the devices add, and is that of 95 % of the chirps.

| Between the two homes, there and back | Heard | Mouth to ear |
|---|---|---|
| 40 ms, nothing lost | all | 86 and 87 ms |
| 40 ms, 1 % lost | all | 96 and 107 ms |
| 160 ms, up to 15 ms more or less on each line, 6 % lost | all | 178 and 185 ms |
| 40 ms, 1 % lost, UDP blocked | all | 108 and 115 ms |
| 40 ms, 1 % lost, one network gone for 5 s | all but those 5 s | 96 and 107 ms |

Twelve calls with an outage of 5 s, before and after the change to the jitter buffer: in 5 of them, the one whose network was fine heard the other 4 to 13 s later than the other way round. Now everybody hears everybody as soon as the network is back, after 112 ms at most in the middle of each call. In the buffer's simulation, the delay after an outage of 1.3 s was 1,007 ms, and is 67 ms.

## Alternatives

- **Shorter times for strangers when it is crowded.** Every connection would need a new timer then, and whoever makes them faster than they end still wins.
- **Closing those of the address with the most.** With many addresses, each has only a few.
- **An installer that brings Microsoft's package for the runtime.** It needs an administrator, which our installer does not.
- **Only part of the runtime linked in, and the rest from Windows.** It saves about 200 KB, and Windows Update would care for that part. But then there are two runtimes to think of in place of one.

## Consequences

- This is no protection from a flood. Whoever has enough machines can fill the line to the server or its processor with handshakes, and only what is in front of it helps against that. [The guide for hosting](../self-hosting.md#if-somebody-floods-it) says what to do.
- With enough addresses that come back all the time, somebody can still get most of the free places. Then others have to try more than once.
- While such a flood goes on, a sign-in can lose its connection before it is done, if so many others come in that moment. The app says that the server was not reached.
- A fix for Microsoft's C runtime comes with a new release of ours, and not with Windows Update.
- The calls in CI are no replacement for one between two homes with real microphones, which is still to be made before Phase 4 is done. Real routers and mobile networks have habits that nobody simulates.
