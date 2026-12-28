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
- **Everything else** goes by the address that it came from, once ICE has chosen it. The check for that is signed with the client's password, but someone who has a place too can send theirs from a forged address. So a check does not prove that they are there. Only the handshake does.
- **An address stays with the client that is connected there** until it leaves its room. Otherwise a forged check could take the voice of whoever is there.
- **Until someone is connected, the latest one to choose the address has it,** and each can do so once. So a check that was forged beforehand does not keep the owner away, and more of them change nothing. Whoever loses the address so has their place ended at once, as it can no longer be used.

### What is passed on

A packet that opens goes to all others in the room, with nothing in it changed. Each of them gets it protected under keys of its own. So only that is passed on which a client of Duydaş sends:

- **Voice** in Opus, from the source that this client was given, of 1,200 bytes at most, without header extensions, padding or further sources.
- **Reports** in the form in which a client writes them: one on what it sent and heard, from at most 16 sources, and after it possibly its own name and a goodbye. If a packet has anything else in it, all of it is dropped. The first report has to be there because SRTCP takes the source for its keys from the packet's start. If something else is there, one client could use up everybody's keys with sources that do not exist.
- **So much of it:** 75 packets and 12,000 bytes of voice a second, and one report a second. A client sends 50, about 4,600 and a quarter. What comes late may come at once, up to 2 seconds of voice and 5 reports. Without a limit, one client could have the server send 24 times what it sends itself.

**The server gives each client its source number.** Clients that choose their own can choose the same one, and the server would have to rewrite what it passes on. This way it only compares. The others can also be told whose number it is.

**When someone goes, the server says goodbye for them,** if the others have heard anything of them. So nobody waits for more of their voice, whether they left, were taken out or lost their connection. The goodbye is sent once. Whoever misses it forgets the source after 30 seconds.

**Keys wear out.** A key takes the voice of 1,024 others at most, because SRTP must not forget one that it has seen (ADR 0050), and everyone who joins is a new one. It also takes 2^31 packets of voice at most, which is about 20 days with 25 people speaking all the time. Whoever gets there is taken out with a reason of its own, and gets new keys with a new place. Otherwise they would never hear anyone new again, and nobody would notice.

### Until when a place is there

- **A client that never comes** is given up after 40 seconds, and one that says nothing any more after 30. One that is there but does not finish the handshake has 40 too, and one that never sends a packet after it 123 (ADRs 0052 to 0054).
- **A client whose address changes,** as when a router gives it another port, is given up after 30 seconds too, and may not hear of it from here. The caller tells it, and it joins anew.
- **A client that was taken out** is not told by signalling alone. For 13 seconds the server answers its checks with a refusal, so that it stops within 6 seconds, or 12 if the first answer is lost. Nothing of it is passed on from the first moment.
- **There are at most so many** in a room and on the server. Those just gone do not count, or a server on which everyone comes back at once would refuse some of them. No more of them are kept than may be on the server. If there are more, the first to go is forgotten early, and finds out by itself.

The caller has two things to see to. It takes a client out of its old place before it gives it a new one, as the address belongs to the old one until then. And it limits how often someone may join, because each time costs a handshake, a place for 13 seconds, and one of the 1,024 sources of everyone in the room.

## What it costs

`cargo run --release -p duydas-server --example voice`, on the development machine (i5-11400H, Windows 11). Speakers talk without a pause for ten seconds:

| In the room | Speaking | Of one core | For each packet sent |
|---|---|---|---|
| 5 | 5 | 0.25% | 2.5 µs |
| 25 | 3 | 0.7% | 1.9 µs |
| 25 | 25 | 6.0% | 2.0 µs |
| 100 | 3 | 3.0% | 2.0 µs |

Handing a packet to the system took 4.6 µs more on the loopback interface. With that, a room of 25 with 3 speakers takes about 2.3% of a core. For a client that joins, the server works 3 to 4 ms, almost all of it for the handshake. If this runs in one thread, nobody else's voice goes on during that time, which the jitter buffers take. While the machine compiled something else, all of it took up to a third longer.

## Alternatives

- **Rewriting source numbers, sequences and timestamps,** as general SFUs do. It lets a server switch between speakers behind one source. Duydaş clients take 16 sources at once, and a pause costs almost nothing, as Opus sends no packets then (ADR 0055).
- **Making reports in the server** instead of passing them on. Each client would hear only of its own way to the server, and not of the way on to the listeners, which is what the redundancy of its voice is for. With 25 in a room, 150 small packets a second go out for them.
- **Mixing** all voices into one stream for each listener. That takes a decoder for each speaker and an encoder for each listener, and adds delay.
- **An existing SFU** beside the server. It would be one more program for the operator, and is not in-house (ADR 0021).

## Limits

- **All who speak are passed on.** If more than 16 speak at once, the clients choose, and not the server. With 25 speaking, each listener gets about 1.2 Mb/s.
- **The server can hear.** Voice is encrypted to the server and from it, as `docs/threat-model.md` says. Encryption between the clients is Phase 5.
- **Someone in a room can report losses that they do not have.** The others then add redundancy that nobody needs, at the same bitrate.
- **A forged check at the right moment** still takes an address: after its owner has chosen it, and before their handshake is done. That is about two round trips, and whoever forges it has to have a place and to know the owner's address and port. The owner's place is then ended at once, and they join anew.
- **A listener's first packets of a speaker** can be lost just as the speaker's sequence numbers start over. That listener then does not hear them until they join anew. It happens to about one in 65,536 for each packet lost at the start, and is to be dealt with in the client.
- **Nobody can use it in the app yet.** Sockets, signalling, permissions and the operator's settings are in ADR 0115. A client's `Media` still chooses its own source number and has to learn to take the server's.

## Testing

- **On a simulated network** with 20 ms each way: voice and reports reach all others in the room and nobody else. 28 kinds of packets that a client does not send are dropped, and use up nothing. Floods are cut to what is allowed, at once and over ten seconds, and do not hold up the others. Whoever is taken out neither speaks nor hears, and hears of it also if the first answer is lost. Someone who vanishes, never comes, comes back from the same address, forges another's address before, while or after they connect, or has heard too many others gets what is said above. That a key is worn out by 2^31 packets was not tried.
- **3,000 pieces of junk,** a third of them checks with a real name, change nothing.
- **Twelve random games** in three rooms, with losses of up to 20%. Clients come, speak, go and vanish. Nobody hears anything that was not said in their room, and in the end nothing is left in memory.
- **56 defects** were put into the code on purpose, one at a time. The tests noticed 53 at first, and all of them after some were added. That no source number is given twice was left out: with 100 places taken, it would happen by chance once in 43 million times that someone joins.
