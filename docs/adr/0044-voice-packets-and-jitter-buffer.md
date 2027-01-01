# 0044. Voice packets: RTP, RTCP and the jitter buffer

- Status: Accepted
- Date: 2026-12-11

## Context

Step 7 of ADR 0021 replaces str0m's media stack (ADR 0006) with code of our own. Voice stays on RTP, as WebRTC sends it, so that encryption (SRTP, from an audited library) and the server's forwarding work on standard packets.

Between the codec and the socket, three parts need no library:

- the packet formats: RTP, and RTCP for reports;
- what a receiver keeps of each source: sequence numbers, losses and jitter;
- the jitter buffer: it holds packets until their turn to play, at a delay fitted to the network.

This ADR records those three. Opus (libopus, ADR 0021), SRTP, ICE/STUN and echo cancellation (issue #13) get their own ADRs.

## Decision

The parts live in `duydas-voice`. They have no dependencies and no `unsafe`, and are sans-IO: they take bytes and times, and give bytes and decisions. Sockets, clocks and devices are the caller's, so tests run them on simulated time.

### RTP (`rtp`)

- Packets are read from borrowed bytes per RFC 3550 §5.1: the fixed header, contributing sources, the header extension and padding.
- Header extension elements are read in RFC 8285's one-byte and two-byte forms, and checked when the packet is read, so later reads cannot fail. In the one-byte form, id 15 ends the block, and so does id 0 with a length (§4.2); the elements before them count. A zero byte is padding in both forms. A block in another profile is kept whole, without elements.
- Writing takes the form from the caller, with the two-byte form's four application bits, and refuses elements that do not fit it. A two-byte block is written even with no elements, since its application bits may mean something, zero included; a one-byte block with none is left out. A stream keeps to one form unless both ends agreed to mix them (`a=extmap-allow-mixed`), which only the caller knows. Payload types 64 to 95 are refused: on a port that RTP and RTCP share, as WebRTC's do, RTCP's packet types would be taken for them (RFC 5761 §4). They are still read, as another sender's choice. An error leaves the output as it was.
- RFC 6464's audio level, which lets the server find who speaks without decoding, is read and written. Its value is exactly one byte. It is computed from the root mean square in −dBov (RFC 6465).

### RTCP (`rtcp`)

- Compound packets are read packet by packet:
  - sender and receiver reports with their report blocks;
  - source descriptions with their items;
  - goodbyes with their reason;
  - any other type as its header and body (APP, feedback, extended reports).
- Each packet's length is checked against what is left, and every count against the bytes it covers. Padding is refused on any packet but the last, and when it is not whole words. A source description refuses bytes after its last chunk and a chunk end that is not zeros. A goodbye refuses padding after its reason that is not zeros, and bytes after it. Sender and receiver reports give the bytes after their report blocks to the caller, as a profile's extension (§6.4.3). A packet that cannot be read ends the iteration.
- Two checks of RFC 3550 §A.2 are left out: that a compound starts with a report, and that it has a CNAME. RFC 5506 lets reduced-size RTCP drop both.
- Writers append sender and receiver reports, a source description with the CNAME, and goodbyes. CNAMEs and reasons are taken as `&str`, since RTCP's text is UTF-8 (§6.5); what is read stays bytes, as another sender wrote it.
- Cumulative loss is 24-bit signed on the wire. It is clamped when written and sign-extended when read.
- A report block gives the round trip to the sender it reports on (§6.4.1). A negative result, from clocks that disagree, is none.

### Reception (`reception`)

One source's sequence numbers, losses and jitter, as appendix A computes them:

- **Extended sequence numbers** (A.1). A jump of 3,000 or more ahead, or of 100 or more behind, is taken as a restart only when the packet numbered after it comes too. Packets in between count as before, as in A.1's code. The caller then resets the jitter buffer.
- **A first packet counts at once.** A.1's `MIN_SEQUENTIAL` of 2 would hold it back until a second follows. SRTP already authenticates every packet, which is what the probation guards against.
- **Losses by interval** (A.3), with duplicates counting against them, as the RFC has it.
- **Interarrival jitter** (A.8), in the RTP clock's units, smoothed by 1/16.
- **The last sender report**, to echo with the time held.

### The jitter buffer (`jitter`)

Every packet holds one frame (20 ms of Opus at 48 kHz by default). The caller asks for a frame each time the audio device needs one, and that is a packet's turn. The answer is one of:

- **`Frame`**: the turn's packet.
- **`Recover`**: the turn's packet is missing but the next one is here. Its redundancy (Opus's in-band FEC) can rebuild the frame.
- **`Conceal`**: no packet. It is lost, late, or was not sent in a pause (DTX).
- **`Silence`**: the source has not started, or has stopped.

**Margins.** A packet's margin is how long before its turn it arrived; a late packet's is negative. The buffer keeps the last 250 margins, five seconds of packets.

- **It grows by a frame** when the 5% quantile of the margins is below zero, or when three of the last eight margins are. It grows by concealing one more frame before the next packet plays.
- **It shrinks by a frame** when the quantile is over a frame and a half, at a turn that has no packet and whose next packet has not come either, as in a pause. That costs nothing. A turn whose next packet is there is a loss amid speech, and is recovered instead.
- **It drops a frame that has a packet** when the quantile has been over two and a half frames for a second, and then one each second. With more than five frames it goes faster, up to ten in a second, and packets that a network kept during an outage are passed over ([ADR 0131](0131-strangers-give-way.md)).

**Choosing the quantile.** The 5% quantile follows the simulations below. At 1%, a network that delays 2% of packets by 100 to 300 ms kept the delay over 250 ms. At 5% it plays them at 67 ms, with 1.9% of packets late and concealed. A rare spike is cheaper to conceal than to wait for. The rule on three of the last eight catches a step in the network's delay, which the quantile would reach only after a dozen late packets. Spikes seldom come three at once.

**Losses and FEC.** A frame can be recovered from the next packet only if that packet is already there at the lost frame's turn, a frame early. So after a loss the margins above are a frame higher for ten seconds. A loss is one or two turns without a packet between turns that played; pauses in sending are longer. A network without losses does not pay that frame.

**Late packets.** A packet that comes after its turn is concealed and its margin counted. Copies of it that come later count as duplicates, so that one late packet duplicated by the network does not look like a rise in delay. A packet later than the most the buffer holds says nothing of the delay to keep, since no delay would have played it, and its margin is not counted: two packets that come ten seconds late do not hold up those that follow.

**Timing.** Timestamps are extended past their wrap. Slots are counted from the first packet, rounded to a frame. A packet further ahead than the most the buffer holds (one second by default, ten at most) is held aside. As with a jump in sequence numbers (A.1), the buffer starts over from it only when another packet comes as many frames from it as the time since, give or take a few: the next one, one it overtook, or the next after a pause in sending. It starts from the earlier of two that came together, and from the newer when the held one came a pause earlier, which playing would add to the delay, or when the buffer cannot hold both. A stray alone changes nothing and the stream plays on. If the stream reaches a held packet's slot after all, the packet fills its gap. With nothing for a second and nothing waiting, the buffer answers `Silence` and keeps counting turns, so a source that resumes on its own clock plays in step. After such a second, a packet behind the next turn starts the buffer over when it is newer than any before: the source resumed with its clock where it stopped. An older one is a stale copy and is late, unless a second of late packets has come in a run, fifty of them over a second, each one to a few frames after the one before and within half a second of it, as packets delivered in bursts come: then the source went back in time for good, as a broken sender's would after two stray packets far ahead, and the buffer follows it rather than stay silent. Copies of one old packet, strays, and a burst of old copies at once do not make such a run, nor stop one; a packet whose turn the buffer remembers playing never starts it over. A replay of a second or more of old packets at a sender's pace would still be taken for such a source and play again. SRTP's replay protection (RFC 3711 §3.3.2) drops those before they reach the buffer. So it does for old copies after a source went back in time, whose timestamps its new packets reuse: by timestamp alone, the buffer cannot tell them apart. The first packet waits 30 ms, and at most two frames short of the most the buffer holds (960 ms of one second), so that it plays before the packets behind it fill the buffer. Together with the wait for the device's next turn, that keeps the first margins under the point where frames would be dropped. Until then, a packet that the first overtook moves the start back to it, unless it is no newer than the last frame that played before a restart. If such packets moved the start back further than the buffer holds, the oldest are dropped rather than the stream taken for a jump. The buffer holds at least four frames, so that a loss of two is told from the turn before it.

**Memory and cost.** Packets go into a ring of slots allocated once. A payload over 1,500 bytes is refused. A push and a pop together take under 1 µs in a release build (0.6 to 0.8 µs from run to run), under 0.005% of one core per speaker.

**No time-stretching.** Frames are dropped and concealed whole. NetEq instead stretches or squeezes decoded audio, which would need signal processing on decoded audio. That waits for the codec and for listening tests that show it is needed.

## Tests

Unit tests:

- **RTP:**
  - packets read back as written, in both extension forms, and each form's bytes are as RFC 8285 lays them out;
  - padding is taken off, and bad padding refused;
  - id 15, and id 0 with a length, end the one-byte form without losing the packet;
  - packets cut at every length are refused;
  - writing refuses what the form asked for cannot hold, and payload types RTCP's collide with, leaving the output untouched;
  - a two-byte block with application bits and no elements is written;
  - audio levels follow RFC 6465, and a value of more than one byte is refused.
- **RTCP:**
  - a compound packet of every type reads back as written;
  - cumulative loss keeps its sign and is clamped;
  - a round trip comes from an echoed report, and none from a negative one;
  - bad versions, misplaced padding, padding of part of a word, counts past the end, bytes after a goodbye's reason or in its padding, and in a chunk's end are refused;
  - a profile's extension after a receiver report's blocks is kept;
  - NTP time counts from 1900, and far times wrap rather than overflow.
- **Reception:**
  - sequence numbers extend past the wrap with a late duplicate;
  - interval losses match A.3;
  - 99 behind is late, 100 behind is a jump (A.1's bound);
  - a restart needs the packet after the jump;
  - jitter is zero for steady packets and converges for uneven ones;
  - reports echo the sender report with the time held.
- **Mutations:** 50,000 changed, cut and extended packets each for RTP and RTCP. Nothing panics. Every RTP packet that parses, with no header extension or one in RFC 8285's forms and a payload type the writer takes, writes back in its form to one that reads the same: header, contributing sources, elements and payload.

The jitter buffer runs against a simulated call. A sender makes a frame every 20 ms of its clock, and a network from a seeded generator delays, loses and reorders the packets. A device on the receiver asks for a frame every 20 ms of its own clock, 7 ms off the sender's beat. Latency is measured from sending to playing; these numbers are from the run that the assertions bound.

| Network | Latency p50 / p95 | Late | Other |
|---|---|---|---|
| 30 ms, steady | 67 / 67 ms | 0 | every turn plays |
| 30–90 ms, uniform, pauses | 107 / 107 ms | 0 | |
| 30–40 ms, 2% of packets 100–300 ms later | 67 / 67 ms | 1.9% | |
| 30–40 ms, 5% of packets 50–150 ms later | 127 / 167 ms | 3.1% | |
| 30 ms, 3% lost | 67 / 67 ms | 0 | 77 of 78 losses recovered |
| 30–50 ms, 1% lost | 87 / 87 ms | 0 | 20 of 20 recovered |
| 30 ms, two in a row lost every second | 67 / 67 ms | 0 | the second of each pair recovered: 58 of 58 |
| 30 ms, a step to 150 ms for 2 s | 47 / 47 ms after it | 0.5% | grows 9 frames, then shrinks back |
| 30–50 ms, sender 500 ppm fast, 10 min | 90 / 100 ms at the end | 0 | 15 frames dropped |
| 30–50 ms, receiver 500 ppm fast, 10 min | 73 / 87 ms at the end | 0.03% | 14 frames grown |

Where the sender pauses, in four-second stretches of speech with a second of DTX between, shrinking happens in the pauses and no frame with a packet is dropped. Other tests cover:

- timestamps that wrap;
- a source that stops for ten seconds and resumes in step;
- a jump that starts the buffer over once the packet after it confirms it, and not before; one followed when every pair of its packets comes swapped, its first frame included; one into a pause in sending, a packet every 400 ms, whose confirming packet plays within 100 ms of coming, with buffers of one and ten seconds; and one too wide for a buffer of 40 ms, which goes on from the newer packet;
- a packet held as too far ahead playing in its turn once the stream reaches it;
- packets that overtook the first, before it played, not making the stream look like a jump;
- duplicates and late packets, and copies of a late packet counted once;
- a packet overtaken by the first still playing;
- a loss amid speech recovered rather than skipped by shrinking;
- an old copy after a pause not played again, nor moving a new start back to it, while a source that resumes with its clock where it stopped is;
- eleven copies of an old packet neither playing it nor restarting the buffer, nor sixty-one old copies at once, nor a frame the buffer played after a second of copies at a sender's pace, nor an old copy that does not go on with such a run, nor one that would but comes a second after a burst, nor fifty timestamps within one frame;
- a sender that went back in time for good being followed after a second, also when its packets come twelve at a time;
- a first packet asked to wait as long as the buffer holds still playing, first;
- packets ten seconds late not holding up the next;
- a stray timestamp far ahead changing nothing;
- a buffer of 40 ms still telling a loss of two;
- a reset leaving nothing buffered, and forgetting the losses it saw.

Random pushes and pops with 20 seeds, a quarter of them with random timestamps, check that between restarts what plays moves forward in timestamp, so nothing plays twice or out of order, and that every seed plays, even one whose first packet is a stray.

Each rule above has a test that fails without it. Taking out the rule on three of the last eight makes the step test fail with 18 late packets. Taking out the frame kept for FEC makes the loss test recover nothing. Counting only single losses fails the pairs test. The rules on shrinking, late copies, very late packets, old packets after a pause, jumps confirmed in step with the time, in either order and from the newer when both do not fit, held packets that fill a gap, dropping the oldest before the first frame, runs that go on a frame to a few at a time, within a burst's pause of each other and at a sender's pace, remembered turns, overtaken first packets, the longest first wait, the smallest ring and resets each fail their own test, or the random one, which a stray first packet would otherwise leave silent.

## Consequences

- Every packet must hold one frame of the configured length. Our sender sends 20 ms frames. Opus packets of other lengths from other senders would be misplaced.
- A device that asks for frames on its own beat adds up to a frame of margin (17 ms in the simulations), on top of the network's jitter.
- Up to a few percent of packets can be late and concealed on networks with rare large spikes. That is the price of keeping the delay inside the 150 ms mouth-to-ear budget.
- Telling a source that jumped or went back in time from strays and stale copies by timestamps and arrival times alone is a heuristic. Independent reviews (seven rounds with Codex) found sequences that still fool it, each needing an unlikely network, and none needing a usual one: two delivery paths a quarter second apart carrying one source after a jump keep it silent, and a second of packets held back by the network for over a second, then delivered in bursts, can play after newer ones, across a restart. Sequence numbers, which `reception` tracks, and SRTP's replay window will settle these better once the receive path joins them; until then the behaviour is pinned by the tests above.
- Not verified yet: real networks, listening to concealed and dropped frames (there is no codec yet), and senders other than our own.
- Next in step 7: the Opus binding, then SRTP and ICE/STUN, then echo cancellation and noise suppression with the end-to-end measurement of issue #13.
