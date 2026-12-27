# 0114. Passing voice on

- Status: Accepted
- Date: 2026-12-28

## Context

In a call, each client sends its voice to the server once, and the server sends it to the others (ADR 0006). The two ends of one client's transport are done (ADR 0054). What was missing is the part between the clients: whose datagram it is that came to the one port, who is to get it, and what of it may be passed on. ADRs 0054 and 0055 left three things to it: telling clients apart, giving each its own source number (SSRC), and seeing to it that nobody speaks as somebody else.

## Decision

`duydas_server::sfu::Sfu` is a state machine like the gateway (ADR 0070). It knows neither sockets nor clocks nor the database. It is told what came, from where and at what time, and gives each datagram to a function that sends it. So all of it can be tried on a simulated network, with the real transports at both ends.

**It does not decide who may be in a room.** Whoever asks is let in with `join`, and taken out with `leave`. The caller looks at the permissions before the first, and calls the second when they are gone.

### Whose datagram it is

- **A check of ICE** has the server's own name for this client in it, 8 random characters. That finds the client. ICE then verifies the check itself.
- **Everything else** goes by the address that it came from, once ICE has chosen it. Before that, nobody has proved to be there.
- **An address stays with the client that has it** for as long as that one is in a room. Otherwise someone with a place in another room could send checks from a forged address, and take the voice of whoever is there.

### What is passed on

A packet that opens goes to all others in the room, with nothing in it changed. Each of them gets it protected under keys of its own. So only that is passed on which a client of Duydaş sends:

- **Voice** in Opus, from the source that this client was given, of 1,200 bytes at most, without header extensions, padding or further sources.
- **Reports** that are only about this client's own source, or what it heard: sender and receiver reports, names and goodbyes. If one part of a packet is anything else, all of it is dropped.
- **So much of it:** 75 packets and 12,000 bytes of voice a second, and one report a second. A client sends 50, about 4,600 and a quarter. What comes late may come at once, up to 2 seconds of voice and 5 reports. Without a limit, one client could have the server send 24 times what it sends itself.

**The server gives each client its source number.** Clients that choose their own can choose the same one, and the server would have to rewrite what it passes on. This way it only compares. The others can also be told whose number it is.

**When someone goes, the server says goodbye for them,** if the others have heard anything of them. So nobody waits for more of their voice, whether they left, were taken out or lost their connection.

### Until when a place is there

- **A client that never comes** is given up after 40 seconds, and one that says nothing any more after 30 (ADRs 0052 and 0054).
- **A client that was taken out** is not told by signalling alone. For 13 seconds the server answers its checks with a refusal, so that it stops within 6 seconds, or 12 if the first answer is lost. Nothing of it is passed on from the first moment.
- **There are at most so many** in a room and on the server, and those just gone count until they are forgotten.

## What it costs

`cargo run --release -p duydas-server --example voice`, on the development machine (i5-11400H, Windows 11) while it compiled something else. Speakers talk without a pause for ten seconds:

| In the room | Speaking | Of one core | For each packet sent |
|---|---|---|---|
| 5 | 5 | 0.31% | 3.1 µs |
| 25 | 3 | 0.88% | 2.5 µs |
| 25 | 25 | 8.2% | 2.7 µs |
| 100 | 3 | 3.4% | 2.3 µs |

Handing a packet to the system took 4.9 µs more on the loopback interface. With that, a room of 25 with 3 speakers takes about 2.6% of a core. For a client that joins, the server works about 4 ms, almost all of it for the handshake. If this runs in one thread, nobody else's voice goes on during those 4 ms, which the jitter buffers take.

## Alternatives

- **Rewriting source numbers, sequences and timestamps,** as general SFUs do. It lets a server switch between speakers behind one source. Duydaş clients take 16 sources at once, and a pause costs almost nothing, as Opus sends no packets then (ADR 0055).
- **Making reports in the server** instead of passing them on. Each client would hear only of its own way to the server, and not of the way on to the listeners, which is what the redundancy of its voice is for. With 25 in a room, 150 small packets a second go out for them.
- **Mixing** all voices into one stream for each listener. That takes a decoder for each speaker and an encoder for each listener, and adds delay.
- **An existing SFU** beside the server. It would be one more program for the operator, and is not in-house (ADR 0021).

## Limits

- **All who speak are passed on.** If more than 16 speak at once, the clients choose, and not the server. With 25 speaking, each listener gets about 1.2 Mb/s.
- **The server can hear.** Voice is encrypted to the server and from it, as `docs/threat-model.md` says. Encryption between the clients is Phase 5.
- **Someone in a room can report losses that they do not have.** The others then add redundancy that nobody needs, at the same bitrate.
- **It is not in use yet.** Sockets, signalling, permissions and the settings for the operator come next.

## Testing

- **On a simulated network** with 20 ms each way: voice and reports reach all others in the room and nobody else. Fourteen kinds of packets that a client does not send are dropped, and use up nothing. Floods are cut to what is allowed, and do not hold up the others. Whoever is taken out neither speaks nor hears. Someone who vanishes, never comes, comes back from the same address or forges another's address gets what is said above.
- **3,000 pieces of junk,** a third of them checks with a real name, change nothing.
- **Twelve random games** in three rooms, with losses of up to 20%. Clients come, speak, go and vanish. Nobody hears anything that was not said in their room, and in the end nothing is left in memory.
- **40 defects** were put into the code on purpose, one at a time. The tests noticed 35 at first, and 39 after some were added. The last one gives a source number twice, which happens by chance once in billions.
