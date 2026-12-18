# 0055. The media pipeline: from the microphone to RTP, and from RTP to the speakers

- Status: Accepted
- Date: 2026-12-18

## Context

The parts that a call's audio passes through are built, each with its own tests:

- echo cancellation (ADR 0047), and noise suppression that also takes down the residual echo (ADR 0046, ADR 0048);
- Opus (ADR 0045);
- RTP, RTCP, reception statistics and the jitter buffer (ADR 0044);
- the transport that carries them to the SFU (ADR 0054).

Nothing yet puts them together. The audio spike (ADR 0019) needs that: it runs a call from the microphone to the speakers and measures it. The transport left the media layer one duty: a client is to send RTCP every few seconds, muted or not, because the SFU ends a call when no packet of the client's has opened for 30 s (ADR 0054).

## Decision

`duydas_voice::media::Media`, sans-IO, the client's side of one call. It takes 10 ms of the microphone at a time and gives the RTP packets to send. It takes the RTP and RTCP packets the transport opened, and gives the speakers 20 ms at a time. It also gives the reports to send. Moving audio between the devices and this, at their pace, and packets between this and the transport, is the caller's.

### Out

Each 10 ms of the microphone goes through, in order:

1. **The echo canceller**, which also gives its estimate of the echo.
2. **The noise suppressor**, which uses that estimate to take down the echo that is left, with 10 ms of delay.

Two hops make a 20 ms frame, which Opus encodes into an RTP packet.

- **Opus:** mono, tuned for speech (`VOIP`, voice signal), at 32 kb/s. That is within the 28 to 40 kb/s RFC 7587 §3.1.1 gives for fullband speech. libopus takes in-band forward error correction out of the same bitrate.
  - **Forward error correction** is on. Opus sizes its redundancy for the loss it is told: the most that any report in the last 10 s says, at least 1%; 5% while none counts, before the first and once they stop. It is told at each frame, so a report stops counting when its 10 s are up, whether or not another comes.
  - **DTX is on**, so a pause costs a packet every 400 ms rather than 50 a second. A packet of two bytes or fewer stands for a pause and is not sent.
- **RTP:** payload type 111, which browsers offer for Opus. It is dynamic, so the two ends agree on it (RFC 7587 §7). Timestamps count 960 a frame at 48 kHz (RFC 7587 §4.1), pauses included. The marker bit starts each talkspurt: the first packet, and the first after a pause or after being muted (RFC 3551 §4.1).
- **Random identifiers:** the SSRC, the first sequence number and the first timestamp are random (RFC 3550 §5.1). So is the canonical name: 96 bits (RFC 7022 §5), written in Base64 as 16 characters (§4.2), and new for each call (§4.1). These identifiers do not link one call to another.
- **Muted:** nothing is sent. The caller still gives the microphone's hops, so that the echo canceller keeps learning and its count of hops stays exact. Reports go on.
  - The noise suppressor is given silence while muted. Otherwise the hop it holds, and what its windows overlap, would be heard after unmuting.
  - Opus is reset on the first frame after muting: what it held is from before, maybe minutes ago.

The caller gives the device's lost hops as zeros, as ADR 0047 asks, so that the count stays exact.

### In

Each source the SFU forwards, told apart by its SSRC, has its own reception statistics, jitter buffer (ADR 0044) and Opus decoder. A source starts with its first packet.

- **What is dropped:**
  - packets of another payload type;
  - packets with the call's own SSRC;
  - empty payloads;
  - packets of a source that said goodbye in the last 5 s, still on the way. A goodbye is remembered even for a source not playing: it may overtake the first packet, or come after the source gave up its place;
  - new sources while 16 are taken and none has paused for 2 s.
- **At most 16 sources,** each with a decoder. When all are taken, a new source takes the place of the one whose voice paused longest, once that pause is 2 s. So a lively call where more than 16 speak within 30 s loses no one for long. And no one can hold the places with a packet now and then.
- **A restart of a source's sequence numbers** starts its reception statistics over (RFC 3550 A.1). It leaves the jitter buffer as it is, which departs from ADR 0044's advice to reset it: the buffer follows the timestamps, a jump in them included (ADR 0044, Timing).
- **A source ends** with an RTCP goodbye, or 30 s after its last RTP packet: five report intervals and more (RFC 3550 §6.3.5), and as long as the SFU waits for a silent client. Its reports do not keep it, so a muted source frees its decoder.
- **Each 20 ms the speakers need,** every source gives a frame. The frame is decoded, recovered from the next packet's redundancy, or concealed, as its jitter buffer says. Only 20 ms frames are sent, so a packet that decodes to anything else, or does not decode, is concealed.
- **The frames are summed**, and the sum is clipped to full scale. What is mixed is what the echo canceller is told is played. So `play` is to be called for every 20 ms the device plays, silence included, as the device takes it.

### Reports

A compound RTCP packet goes about every four seconds:

- **The interval** is RFC 3550 §6.3: the 5 s minimum, halved for the first report, times a random factor from 0.5 to 1.5, over e − 3/2. That division makes up for timer reconsideration (§6.3.3), which is left out, so the mean is 4.1 s.
- **The bandwidth term is left out.** A report with 16 blocks is about 450 bytes, some 510 with SRTCP and UDP/IP. Every four seconds that is about 1 kb/s, under 5% of 32 kb/s, so the minimum always governs.
- **The packet** is a sender report while voice went in this interval or the one before (RFC 3550 §6.3.8), and a receiver report otherwise. It carries a block on each source heard since the last report (§6.4), and then the canonical name. A source that paused gets no block, so its sender is not told its packets came through when none went.
- **The sender report's RTP timestamp** is the clock at the moment of the report, counted from the last frame. That frame's first sample was taken a frame and the suppressor's delay before the frame was complete.
- **Reports from the others** on this stream give:
  - the round trip (RFC 3550 §6.4.1);
  - the share lost, which goes to Opus.

  Each one's latest report counts for 10 s, and the most any says is lost is taken. An SFU that forwards every listener's reports would otherwise have Opus's redundancy jump with each one: a clean path's report would undo a lossy one's. Sender reports also give the time that the next reports on their source echo.
- **On leaving,** `goodbye` writes a last report and a goodbye (RFC 3550 §6.6). Nothing is to be sent after it.

### Left out

- **The audio level of each packet** (RFC 6464), which the SFU would use to tell who speaks: it needs an extension ID from signalling.
- **Retransmission, congestion control and bitrate adaptation.** The bitrate is fixed; the redundancy follows the loss.
- **Stereo, other codecs, and lip sync.**
- **SSRC collisions,** which the SFU is to prevent when it forwards. It is also to bind each SSRC to the participant who sends it.
- **Clock drift.** The jitter buffer handles drift between the sender and the speakers (ADR 0044). Echo cancellation does not handle drift between the microphone and the speakers (ADR 0047).

## Tests

Twenty-four unit tests, and a measurement. Ten of them run a call between two ends, in steps of 10 ms, over a link with a fixed delay and losses from a seeded generator. Each end's speakers ask for 20 ms every other step, before the microphone's 10 ms are taken.

- **Packets:**
  - every packet is Opus with payload type 111 and the call's SSRC, and decodes to 20 ms;
  - sequence numbers go up by one, timestamps by multiples of 960;
  - the marker bit is set on the first packet and after each pause, and only there;
  - the stream's counts match what went.
- **Redundancy:** over half the packets carry the frame before them again: recovering that frame from them gives other than concealing it. That holds in the first five seconds and after reports said nothing was lost. Seen, not asserted: without forward error correction, or with Opus told that nothing is lost, almost none do.
- **Recovery:** the same packets played whole and with every seventh missing. The lossy play follows the whole one with a correlation over 0.82, at a lag of 0. Measured, concealing the lost frames or playing the next frame in their place gives 0.76 and 0.78.
- **Voice in time:**
  - the other end's output follows the speech, with a correlation of their 5 ms envelopes over 0.85;
  - it comes 70 to 100 ms after the microphone's hop with 20 ms on the network. Measured, it is 77 ms, and 57 ms without the network. That is from a hop handed in to its sound handed to the speakers. The noise suppressor's 10 ms, the wait for a frame to fill, Opus's look-ahead, the jitter buffer's first 30 ms and the wait for the speakers' next turn make it up. The devices' buffers come on top; the audio spike measures them;
  - nothing is lost or late.
- **Pauses:** ten seconds of silence cost at most 35 packets: the first 200 ms, then one every 400 ms.
- **Muted:**
  - after eight seconds of speech, no voice goes;
  - the reports go on, as receiver reports from the third after muting;
  - unmuted in the middle of a word, the first frame goes at once and starts a talkspurt;
  - speech muted and then silence unmuted: what goes after is over 60 dB below the speech. Without silencing the suppressor or resetting Opus it is 9 and 18 dB below.
- **Reports:**
  - the first comes within 1.03 to 3.08 s, in each of 100 calls;
  - in an hour of them, every interval comes within 2.05 to 6.16 s;
  - the intervals spread over that range, with their mean within five standard errors of 4.1 s;
  - while voice goes, each is a sender report with the canonical name, 16 characters of Base64;
  - after the last packet, two sender reports and then receiver reports;
  - a sender report's RTP timestamp is the last packet's, plus the time since it went, a frame and the suppressor's 10 ms; its NTP time is the wall clock given;
  - a block goes only on a source heard since the last report;
  - Base64 matches RFC 4648's test vectors.
- **Round trip and loss:**
  - with 30 ms one way and 10 ms back, both ends see a round trip of 40 ms;
  - with a tenth of one way's packets lost, the sender is told so, and the receiver recovers some frames from the redundancy;
  - receiver reports, from an end that is muted, give both too;
  - a block on another source says nothing of the stream;
  - of two listeners' reports, the worse counts; a listener's later report replaces its own; each counts for 10 s;
  - Opus is told 5% at first, then what is reported, 1% for no loss, and 5% again once no report has come for 10 s.
- **Mixing:** two speakers are heard in the mix, each at its lag, and a voice not in it is not. A goodbye ends its source, and a source not heard from goes after 30 s.
- **Bounds:**
  - sources past 16 that come at once are not taken;
  - a newcomer takes the place of the source whose voice paused for 2 s, not sooner;
  - a goodbye frees a place at once, and the source's packets do not bring it back for 5 s, even when the goodbye came first;
  - packets with the call's own SSRC, another payload type, an empty payload, or that do not parse start no source.
- **Echo:** in a call where one end's microphone hears its own speakers, half as loud and 50 ms later, the other end hears that echo over 30 dB down in the last 8 s of 20.
- **Garbage:** 20,000 changed RTP packets and as many RTCP packets, with frames played in between, never panic. The output stays within full scale, and the sources stay bounded.
- **`Media` moves** to another thread, as the one that runs it will be.

**The cost:** one stream sent and five played, with echo cancellation and noise suppression, take 3.0 to 3.4% of one core over three runs. The worst 10 ms step takes under 1.5 ms. The budget is 4% ([performance.md](../performance.md)). That was measured on the development machine (i5-11400H, release build) with `cargo test -p duydas-voice --release -- --ignored --nocapture media::`.

Each of 65 deliberate breakages fails a test:

- **Out:**
  - echo cancellation or noise suppression left out, or nothing told the canceller is played;
  - no forward error correction, or Opus told that nothing is lost;
  - no DTX, or its pause packets sent;
  - a frame of one hop, timestamps by the hop, sequence numbers that stand still;
  - the marker never cleared, or not set after a pause or after being muted;
  - voice sent while muted, the suppressor not given silence while muted, or Opus not reset after;
  - packets, octets or sending not counted.
- **In:**
  - another payload type, the call's own SSRC or an empty payload taken;
  - sources without bound, or one short of it;
  - no place given up, a place given up at once, or the newest source giving up its place;
  - when a source was last heard not kept, so that it times out;
  - a goodbye ignored, forgotten, forgotten for a source not playing, or remembered forever;
  - sources that never time out;
  - the next packet decoded for a recovered frame;
  - frames not mixed, or not clipped.
- **Reports:**
  - one never due, or not scheduled again;
  - the first not halved;
  - the interval not randomized, or not over e − 3/2;
  - always receiver reports, a sender report for one interval only or for ever after the voice;
  - no canonical name, or the wrong Base64 padding;
  - no goodbye, a clock that stands still, or empty blocks;
  - blocks on every source, or a source's being heard not noted or never cleared.
- **Reports from the others:**
  - sender reports' times or blocks ignored;
  - receiver reports ignored;
  - blocks on other sources taken;
  - the loss or the round trip not kept;
  - a listener's later report not replacing its own, the least loss taken, or a report counting for ever;
  - Opus told no loss at all when none is reported, nothing when no report counts, the loss never told, or what it was told not noted.

Earlier runs found nine breakages that failed no test, and the tests above were added for them. One more, resetting the jitter buffer when a source's sequence numbers start over, showed that the reset was not needed: the buffer follows the timestamps. The reset was taken out.

## Consequences

- **A call's media at the client is done,** sans-IO. What remains for a call is moving audio between the devices and this, and packets between this and the transport: threads, buffers between them, and sockets.
- **One thread is to own `Media`.** Its methods take `&mut self`, so a lock shared by the two device callbacks and the network would risk priority inversion. The devices' callbacks are instead to hand samples to that thread through lock-free rings, and the transport's packets come to it too. Splitting `Media` into a capture half and a playback half was considered. It would need the playback half's mix and the reports' loss and round trip to cross between threads all the same, for no gain once one thread runs both.
- **Next: the audio spike** (ADR 0019). It runs this between real devices and over sockets, and measures what the devices add, mouth to ear.
- **The SFU** forwards packets and does not use this. Telling who speaks needs the audio level extension (left out above).
