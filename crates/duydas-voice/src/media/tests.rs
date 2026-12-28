use super::*;
use crate::testing::{self, Rng, SECOND};
use crate::transport::Protocol;
use std::collections::VecDeque;

const TICK: Duration = Duration::from_millis(10);

fn media(start: Instant) -> Media {
    Media::new(start, Duration::from_secs(1_800_000_000)).expect("media")
}

/// One way between two ends: a fixed delay, and losses drawn from a seeded generator.
struct Link {
    delay: Duration,
    loss: f64,
    rng: Rng,
    flight: VecDeque<(Instant, Vec<u8>)>,
}

impl Link {
    fn new(delay: Duration, loss: f64, seed: u64) -> Self {
        Self {
            delay,
            loss,
            rng: Rng(seed),
            flight: VecDeque::new(),
        }
    }

    fn send(&mut self, now: Instant, data: &[u8]) {
        if self.loss > 0.0 && self.rng.unit() < self.loss {
            return;
        }
        self.flight.push_back((now + self.delay, data.to_vec()));
    }

    fn deliver(&mut self, now: Instant, to: &mut Media) {
        while self.flight.front().is_some_and(|(at, _)| *at <= now) {
            let (_, data) = self.flight.pop_front().expect("a datagram");
            match Protocol::of(&data) {
                Some(Protocol::Rtp) => to.receive_rtp(&data, now),
                Some(Protocol::Rtcp) => to.receive_rtcp(&data, now),
                _ => panic!("neither RTP nor RTCP"),
            }
        }
    }
}

/// A call between two ends, in steps of 10 ms. Each end's speakers ask for 20 ms every other
/// step, before the microphone's 10 ms are taken, as a device's buffers would.
struct Call {
    start: Instant,
    step: u32,
    a: Media,
    b: Media,
    ab: Link,
    ba: Link,
    /// What each end played.
    a_played: Vec<f32>,
    b_played: Vec<f32>,
    /// The RTP packets each end sent.
    a_packets: Vec<Vec<u8>>,
    /// The reports each end sent, and when.
    a_reports: Vec<(Duration, Vec<u8>)>,
}

impl Call {
    fn new(ab: Link, ba: Link) -> Self {
        let start = Instant::now();
        Self {
            start,
            step: 0,
            a: media(start),
            b: media(start),
            ab,
            ba,
            a_played: Vec::new(),
            b_played: Vec::new(),
            a_packets: Vec::new(),
            a_reports: Vec::new(),
        }
    }

    fn now(&self) -> Instant {
        self.start + TICK * self.step
    }

    fn tick(&mut self, a_mic: &[f32; HOP], b_mic: &[f32; HOP]) {
        let now = self.now();
        self.ab.deliver(now, &mut self.b);
        self.ba.deliver(now, &mut self.a);
        if self.step.is_multiple_of(2) {
            self.a_played.extend_from_slice(self.a.play(now));
            self.b_played.extend_from_slice(self.b.play(now));
        }
        if let Some(packet) = self.a.capture(a_mic, now) {
            self.a_packets.push(packet.to_vec());
            self.ab.send(now, packet);
        }
        if let Some(packet) = self.b.capture(b_mic, now) {
            self.ba.send(now, packet);
        }
        let mut report = Vec::new();
        if self.a.poll_report(now, &mut report) {
            self.a_reports.push((now - self.start, report.clone()));
            self.ab.send(now, &report);
        }
        report.clear();
        if self.b.poll_report(now, &mut report) {
            self.ba.send(now, &report);
        }
        self.step += 1;
    }

    /// Runs with `a` saying `a_mic` and `b` silent.
    fn run(&mut self, a_mic: &[f32]) {
        for hop in a_mic.as_chunks::<HOP>().0 {
            self.tick(hop, &[0.0; HOP]);
        }
    }
}

fn steady(delay_ms: u64) -> Call {
    Call::new(
        Link::new(Duration::from_millis(delay_ms), 0.0, 1),
        Link::new(Duration::from_millis(delay_ms), 0.0, 2),
    )
}

/// The power over 5 ms, each millisecond: shorter windows follow the pitch, not the words.
fn envelope(samples: &[f32]) -> Vec<f32> {
    (0..samples.len().saturating_sub(240) / 48)
        .map(|ms| testing::power(&samples[ms * 48..ms * 48 + 240]))
        .collect()
}

/// The lag, in milliseconds up to `max`, at which `output` best follows `input`, and how well:
/// the correlation of their envelopes there.
fn delay(input: &[f32], output: &[f32], max: usize) -> (usize, f32) {
    let x = envelope(input);
    let y = envelope(output);
    let n = x.len().min(y.len().saturating_sub(max));
    let mean_x = x[..n].iter().sum::<f32>() / n as f32;
    (0..=max)
        .map(|lag| {
            let y = &y[lag..lag + n];
            let mean_y = y.iter().sum::<f32>() / n as f32;
            let (mut xy, mut xx, mut yy) = (0.0, 0.0, 0.0);
            for (a, b) in x[..n].iter().zip(y) {
                let (a, b) = (a - mean_x, b - mean_y);
                xy += a * b;
                xx += a * a;
                yy += b * b;
            }
            (lag, xy / (xx * yy).sqrt().max(f32::MIN_POSITIVE))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .expect("a lag")
}

fn speech(seconds: f32, seed: u64) -> Vec<f32> {
    testing::speech(seconds, seed).samples
}

#[test]
fn media_can_move_to_the_thread_that_runs_it() {
    fn send<T: Send>() {}
    send::<Media>();
}

#[test]
fn packets_carry_opus_in_rtp() {
    let mut call = steady(20);
    call.run(&speech(4.0, 1));
    let packets: Vec<_> = call
        .a_packets
        .iter()
        .map(|data| rtp::Packet::parse(data).expect("RTP"))
        .collect();
    assert!(packets.len() > 100, "{}", packets.len());
    let mut decoder = Decoder::new(Channels::Mono).expect("a decoder");
    let mut pcm = [0.0; FRAME];
    for (i, packet) in packets.iter().enumerate() {
        assert_eq!(packet.header.payload_type, PAYLOAD_TYPE);
        assert_eq!(packet.header.ssrc, call.a.ssrc());
        assert_eq!(decoder.decode(packet.payload, &mut pcm), Ok(FRAME));
        if i == 0 {
            assert!(packet.header.marker);
            continue;
        }
        let before = packets[i - 1].header;
        assert_eq!(packet.header.sequence, before.sequence.wrapping_add(1));
        let step = packet.header.timestamp.wrapping_sub(before.timestamp);
        assert!(step.is_multiple_of(FRAME as u32) && step > 0, "{step}");
        // A packet after a pause starts a talkspurt.
        assert_eq!(packet.header.marker, step > FRAME as u32, "packet {i}");
    }
    assert_eq!(call.a.stats(call.now()).packets as usize, packets.len());
    let octets: usize = packets.iter().map(|packet| packet.payload.len()).sum();
    assert_eq!(call.a.stats(call.now()).octets as usize, octets);
}

/// The share of packets, among those whose frames before and after went too, that carry the
/// frame before them again: recovering that frame from them gives other than concealing it.
fn redundancy(packets: &[Vec<u8>]) -> f64 {
    let packets: Vec<_> = packets
        .iter()
        .map(|data| rtp::Packet::parse(data).expect("RTP"))
        .collect();
    let (mut with, mut all) = (0, 0);
    for i in 2..packets.len() {
        let follows = |a: usize, b: usize| {
            packets[b]
                .header
                .timestamp
                .wrapping_sub(packets[a].header.timestamp)
                == FRAME as u32
        };
        if !follows(i - 2, i - 1) || !follows(i - 1, i) {
            continue;
        }
        let mut recovering = Decoder::new(Channels::Mono).expect("a decoder");
        let mut concealing = Decoder::new(Channels::Mono).expect("a decoder");
        let mut pcm = [0.0; FRAME];
        for packet in &packets[i.saturating_sub(10)..i - 1] {
            recovering
                .decode(packet.payload, &mut pcm)
                .expect("decoded");
            concealing
                .decode(packet.payload, &mut pcm)
                .expect("decoded");
        }
        let mut recovered = [0.0; FRAME];
        let mut concealed = [0.0; FRAME];
        recovering
            .recover(packets[i].payload, &mut recovered)
            .expect("recovered");
        concealing.conceal(&mut concealed).expect("concealed");
        all += 1;
        if recovered != concealed {
            with += 1;
        }
    }
    f64::from(with) / f64::from(all.max(1))
}

/// The packets one end sends for `voice`, with nothing coming back.
fn sent(voice: &[f32], start: Instant) -> Vec<Vec<u8>> {
    let mut media = media(start);
    voice
        .as_chunks::<HOP>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(step, hop)| {
            media
                .capture(hop, start + TICK * step as u32)
                .map(<[u8]>::to_vec)
        })
        .collect()
}

#[test]
fn packets_carry_the_frame_before_again() {
    // In the first five seconds, while Opus takes a twentieth to be lost until the first
    // report comes.
    let mut call = steady(20);
    call.run(&speech(20.0, 16));
    let (first, last) = call.a_packets.split_at(call.a_packets.len() / 4);
    // Without forward error correction, or with Opus told no packet is lost, it is near 0.
    let share = redundancy(first);
    assert!(share > 0.5, "{share}");
    // And after the reports said nothing was lost.
    assert_eq!(call.a.stats(call.now()).fraction_lost, Some(0));
    let share = redundancy(last);
    assert!(share > 0.5, "{share}");
}

#[test]
fn lost_frames_come_back_from_the_next_packet() {
    // The same packets played twice, once whole and once with every seventh missing. They are
    // made with no reports coming back, so that they are the same every run.
    let start = Instant::now();
    let packets = sent(&speech(10.0, 17), start);
    let mut whole = media(start);
    let mut lossy = media(start);
    let (mut heard, mut missed) = (Vec::new(), Vec::new());
    let mut lost = Vec::new();
    for (i, packet) in packets.iter().enumerate() {
        let at = start + Duration::from_millis(20) * i as u32;
        whole.receive_rtp(packet, at);
        if i % 7 == 3 {
            lost.push(i);
        } else {
            lossy.receive_rtp(packet, at);
        }
        heard.extend_from_slice(whole.play(at));
        missed.extend_from_slice(lossy.play(at));
    }
    let source = lossy.sources().next().expect("a source");
    assert!(source.playout.recovered > 50, "{:?}", source.playout);
    // Recovered, the lossy play follows the whole one closely: closer than concealing the lost
    // frames, or playing the next frame in their place, which come to 0.76 and 0.78.
    let (lag, correlation) = delay(&heard, &missed, 60);
    assert_eq!(lag, 0);
    assert!(correlation > 0.82, "{correlation}");
}

#[test]
fn voice_arrives_whole_and_in_time() {
    let mut call = steady(20);
    let input = speech(8.0, 2);
    call.run(&input);
    let (lag, correlation) = delay(&input, &call.b_played, 300);
    // From the microphone's hop to the speakers' frame: the noise suppressor's 10 ms, the rest
    // of the 20 ms frame, 20 ms on the network, the jitter buffer's first 30 ms and the wait
    // for the device's next turn, and Opus's look-ahead.
    assert!((70..=100).contains(&lag), "{lag} ms");
    assert!(correlation > 0.85, "{correlation}");
    let source = call.b.sources().next().expect("a source");
    assert_eq!(source.ssrc, call.a.ssrc());
    assert_eq!(source.lost, 0);
    // Frames are concealed only in pauses, where no packet was sent.
    assert_eq!(source.playout.late, 0);
}

#[test]
fn pauses_cost_little() {
    let mut call = steady(20);
    // Ten seconds of nothing: Opus's DTX sends a packet every 400 ms.
    call.run(&vec![0.0; 10 * SECOND]);
    let silent = call.a_packets.len();
    // Opus goes into DTX after 200 ms of silence.
    assert!(silent <= 10 + (10 * 1000 - 200) / 400 + 1, "{silent}");
    // Speech sends a packet for each frame it is heard in.
    let mut call = steady(20);
    call.run(&speech(10.0, 3));
    assert!(
        call.a_packets.len() > 3 * silent,
        "{}",
        call.a_packets.len()
    );
    // And the other end plays the pauses as silence, not as noise.
    assert_eq!(call.b.sources().count(), 1);
    assert!(call.b.sources().all(|source| source.lost == 0));
}

#[test]
fn muted_sends_no_voice_but_still_reports() {
    let mut call = steady(20);
    let voice = testing::speech(60.0, 4);
    let hops = voice.samples.as_chunks::<HOP>().0;
    // Eight seconds of speech, then muted.
    for hop in &hops[..800] {
        call.tick(hop, &[0.0; HOP]);
    }
    let sent = call.a_packets.len();
    let reported = call.a_reports.len();
    call.a.set_muted(true);
    assert!(call.a.muted());
    // Muted for four reports more, then on to where a word is under way, on a frame's edge.
    let mut step = 800;
    while call.a_reports.len() < reported + 4 {
        call.tick(&hops[step], &[0.0; HOP]);
        step += 1;
    }
    let resume = (step.next_multiple_of(2)..hops.len() - 4)
        .step_by(2)
        .find(|&hop| {
            voice.words[hop * HOP..(hop + 4) * HOP]
                .iter()
                .all(|&word| word)
        })
        .expect("a word");
    for hop in &hops[step..resume] {
        call.tick(hop, &[0.0; HOP]);
    }
    assert_eq!(call.a_packets.len(), sent);
    // The first two reports after muting may still speak of the voice sent before; from then
    // on they are receiver reports, which speak of none.
    let since = &call.a_reports[reported + 2..];
    assert!(since.len() >= 2, "{}", since.len());
    for (_, report) in since {
        let first = rtcp::packets(report)
            .next()
            .expect("a packet")
            .expect("RTCP");
        assert!(
            matches!(first, rtcp::Packet::ReceiverReport { .. }),
            "{first:?}"
        );
    }
    // Unmuted in the middle of a word, the first frame goes at once, starting a talkspurt.
    call.a.set_muted(false);
    call.tick(&hops[resume], &[0.0; HOP]);
    call.tick(&hops[resume + 1], &[0.0; HOP]);
    assert_eq!(call.a_packets.len(), sent + 1);
    let first = rtp::Packet::parse(&call.a_packets[sent]).expect("RTP");
    assert!(first.header.marker);
}

#[test]
fn whoever_speaks_is_told_from_the_others() {
    let mut call = steady(20);
    let voice = testing::speech(20.0, 4);
    let (a, b) = (call.a.ssrc(), call.b.ssrc());
    // Steps in which there was a word a moment before, and in which there was none for a second.
    let (mut in_word, mut in_pause) = ((0, 0, 0), (0, 0));
    let mut last_word = None;
    for (step, hop) in voice.samples.as_chunks::<HOP>().0.iter().enumerate() {
        call.tick(hop, &[0.0; HOP]);
        let now = call.now();
        let (at_a, at_b): (Vec<_>, Vec<_>) = (
            call.a.speaking(now).collect(),
            call.b.speaking(now).collect(),
        );
        assert!(!at_a.contains(&b) && !at_b.contains(&b), "it says nothing");
        let is_word = voice.words[step * HOP..(step + 1) * HOP]
            .iter()
            .all(|it| *it);
        if is_word {
            last_word = Some(step);
        }
        // What the noise suppressor has to learn at first does not count, nor does the way.
        if step < 200 {
            continue;
        }
        if is_word
            && step >= 12
            && voice.words[(step - 12) * HOP..step * HOP]
                .iter()
                .all(|it| *it)
        {
            in_word.0 += 1;
            in_word.1 += usize::from(at_a == [a]);
            in_word.2 += usize::from(at_b == [a]);
        }
        if last_word.is_none_or(|last| step - last > 100) {
            in_pause.0 += 1;
            in_pause.1 += usize::from(!at_a.is_empty() || !at_b.is_empty());
        }
    }
    assert!(in_word.0 > 100, "{in_word:?}");
    assert!(
        in_word.1 * 100 >= in_word.0 * 98 && in_word.2 * 100 >= in_word.0 * 95,
        "{in_word:?}"
    );
    assert_eq!(in_pause.1, 0, "{in_pause:?}");

    // Muting ends it at once here, and there once the last of it was heard.
    let word = (0..voice.samples.len() / HOP - 40)
        .find(|hop| {
            voice.words[hop * HOP..(hop + 40) * HOP]
                .iter()
                .all(|it| *it)
        })
        .expect("a long word");
    let hops = voice.samples.as_chunks::<HOP>().0;
    let mut call = steady(20);
    for hop in &hops[word..word + 40] {
        call.tick(hop, &[0.0; HOP]);
    }
    let speaks = |media: &Media, now| media.speaking(now).count();
    let now = call.now();
    assert_eq!((speaks(&call.a, now), speaks(&call.b, now)), (1, 1));
    call.a.set_muted(true);
    call.tick(&hops[word], &[0.0; HOP]);
    call.tick(&hops[word], &[0.0; HOP]);
    assert_eq!(speaks(&call.a, call.now()), 0);
    for _ in 0..60 {
        call.tick(&hops[word], &[0.0; HOP]);
    }
    assert_eq!(speaks(&call.b, call.now()), 0);
}

#[test]
fn nothing_said_while_muted_is_sent_after() {
    let start = Instant::now();
    let mut media = media(start);
    let voice = testing::speech(6.0, 20);
    let hops = voice.samples.as_chunks::<HOP>().0;
    // Speech, then speech muted, unmuted on a frame's edge in the middle of a word.
    let unmute = (300..hops.len())
        .step_by(2)
        .find(|&hop| {
            voice.words[(hop - 2) * HOP..hop * HOP]
                .iter()
                .all(|&word| word)
        })
        .expect("a word");
    let mut packets = Vec::new();
    for (step, hop) in hops[..unmute].iter().enumerate() {
        media.set_muted(step >= 200);
        if let Some(packet) = media.capture(hop, start + TICK * step as u32) {
            packets.push(packet.to_vec());
        }
    }
    let before = packets.len();
    assert!(before > 50);
    // Then silence, unmuted.
    media.set_muted(false);
    for step in unmute..unmute + 10 {
        if let Some(packet) = media.capture(&[0.0; HOP], start + TICK * step as u32) {
            packets.push(packet.to_vec());
        }
    }
    // Neither the suppressor's last hop nor what Opus held from before is heard.
    let mut decoder = Decoder::new(Channels::Mono).expect("a decoder");
    let mut heard = Vec::new();
    for packet in &packets[before..] {
        let mut pcm = [0.0; FRAME];
        let payload = rtp::Packet::parse(packet).expect("RTP").payload;
        decoder.decode(payload, &mut pcm).expect("decoded");
        heard.extend_from_slice(&pcm);
    }
    let level = testing::db(testing::power(&heard) / testing::power(&voice.samples));
    assert!(level < -60.0, "{level} dB");
}

#[test]
fn reports_go_every_few_seconds() {
    // An hour of reports, with nothing else: some 880 intervals.
    let start = Instant::now();
    let mut media = media(start);
    let mut times = Vec::new();
    let mut out = Vec::new();
    for step in 0..360_000u32 {
        let now = start + TICK * step;
        if media.poll_report(now, &mut out) {
            times.push((now - start).as_secs_f64());
        }
    }
    // 2.5 s for the first and 5 s after, times 0.5 to 1.5, over e − 3/2, on 10 ms steps.
    let factor = std::f64::consts::E - 1.5;
    for _ in 0..100 {
        let mut media = self::media(start);
        let first = (0..6000)
            .map(|step| start + TICK * step)
            .find(|&now| media.poll_report(now, &mut out))
            .expect("a report");
        let first = (first - start).as_secs_f64();
        assert!(
            (1.25 / factor..=3.75 / factor + 0.01).contains(&first),
            "{first}"
        );
    }
    assert!(
        (1.25 / factor..=3.75 / factor + 0.01).contains(&times[0]),
        "{}",
        times[0]
    );
    let intervals: Vec<f64> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let (least, most) = (2.5 / factor, 7.5 / factor + 0.01);
    assert!(intervals.iter().all(|i| (least..=most).contains(i)));
    // Spread over the whole range, with the mean in the middle: within five standard errors.
    let fewest = intervals.iter().copied().fold(f64::MAX, f64::min);
    let longest = intervals.iter().copied().fold(0.0, f64::max);
    assert!(
        fewest < least + 0.1 && longest > most - 0.1,
        "{fewest} {longest}"
    );
    let mean = intervals.iter().sum::<f64>() / intervals.len() as f64;
    let error = 5.0 / factor / 12f64.sqrt() / (intervals.len() as f64).sqrt();
    assert!((mean - 5.0 / factor).abs() < 5.0 * error, "{mean}");
}

#[test]
fn reports_carry_the_name() {
    let mut call = steady(20);
    call.run(&speech(20.0, 6));
    assert!(call.a_reports.len() >= 3);
    // 96 random bits in Base64.
    assert_eq!(call.a.cname().len(), 16);
    assert!(
        call.a
            .cname()
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
    );
    for (_, report) in &call.a_reports {
        let packets: Vec<_> = rtcp::packets(report)
            .map(|packet| packet.expect("RTCP"))
            .collect();
        assert!(
            matches!(packets[0], rtcp::Packet::SenderReport { ssrc, .. } if ssrc == call.a.ssrc())
        );
        let rtcp::Packet::SourceDescription(chunks) = packets[1] else {
            panic!("{:?}", packets[1]);
        };
        let (ssrc, mut items) = chunks.clone().next().expect("a chunk");
        assert_eq!(ssrc, call.a.ssrc());
        assert_eq!(items.next(), Some((rtcp::CNAME, call.a.cname().as_bytes())));
    }
}

#[test]
fn reports_give_the_round_trip_and_the_loss() {
    // 30 ms one way and 10 ms back; a tenth of what goes one way is lost.
    let mut call = Call::new(
        Link::new(Duration::from_millis(30), 0.1, 7),
        Link::new(Duration::from_millis(10), 0.0, 8),
    );
    let input = speech(40.0, 9);
    let mut b_lost = Vec::new();
    for (i, hop) in input.as_chunks::<HOP>().0.iter().enumerate() {
        // B speaks too, so that its reports are sender reports that A's echo.
        let b = input.as_chunks::<HOP>().0[(i + 300) % (input.len() / HOP)];
        call.tick(hop, &b);
        b_lost.extend(call.b.stats(call.now()).fraction_lost);
    }
    let a = call.a.stats(call.now());
    let round_trip = a.round_trip.expect("a round trip").as_secs_f64();
    assert!((0.039..=0.041).contains(&round_trip), "{round_trip}");
    let b = call.b.stats(call.now());
    let round_trip = b.round_trip.expect("a round trip").as_secs_f64();
    assert!((0.039..=0.041).contains(&round_trip), "{round_trip}");
    // About 26 in 256, over a report's few seconds of packets.
    let lost = a.fraction_lost.expect("a loss");
    assert!((8..=50).contains(&lost), "{lost}");
    // A's reports are lost too, so at any one time there may be none from the last 10 s.
    assert!(!b_lost.is_empty());
    assert!(b_lost.iter().all(|lost| *lost == 0), "{b_lost:?}");
    let source = call.b.sources().next().expect("a source");
    assert!(source.lost > 50, "{}", source.lost);
    // Some of the frames lost came back from the next packet's redundancy.
    assert!(source.playout.recovered > 10, "{:?}", source.playout);
    // A block on another source says nothing of this stream.
    let mut report = Vec::new();
    let other = ReportBlock {
        ssrc: call.a.ssrc().wrapping_add(1),
        fraction_lost: 255,
        ..ReportBlock::default()
    };
    rtcp::write_receiver_report(&mut report, 9, &[other]).expect("a report");
    call.a.receive_rtcp(&report, call.now());
    assert_eq!(call.a.stats(call.now()).fraction_lost, Some(lost));
}

#[test]
fn receiver_reports_give_the_round_trip_and_the_loss_too() {
    // B is muted, so it sends only receiver reports.
    let mut call = Call::new(
        Link::new(Duration::from_millis(30), 0.1, 17),
        Link::new(Duration::from_millis(10), 0.0, 18),
    );
    call.b.set_muted(true);
    call.run(&speech(30.0, 19));
    let a = call.a.stats(call.now());
    let round_trip = a.round_trip.expect("a round trip").as_secs_f64();
    assert!((0.039..=0.041).contains(&round_trip), "{round_trip}");
    let lost = a.fraction_lost.expect("a loss");
    assert!((8..=50).contains(&lost), "{lost}");
}

#[test]
fn sources_are_mixed() {
    let start = Instant::now();
    let mut listener = media(start);
    let mut speakers: Vec<Media> = (0..2).map(|_| media(start)).collect();
    let voices = [speech(6.0, 10), speech(6.0, 11)];
    let mut played = Vec::new();
    for step in 0..voices[0].len() / HOP {
        let now = start + TICK * step as u32;
        if step % 2 == 0 {
            played.extend_from_slice(listener.play(now));
        }
        for (speaker, voice) in speakers.iter_mut().zip(&voices) {
            let hop = voice.as_chunks::<HOP>().0[step];
            if let Some(packet) = speaker.capture(&hop, now) {
                let packet = packet.to_vec();
                listener.receive_rtp(&packet, now);
            }
        }
    }
    assert_eq!(listener.sources().count(), 2);
    // Each voice is heard in the mix, 20 ms less late than over the network, where a voice
    // not in it is not.
    for voice in &voices {
        let (lag, correlation) = delay(voice, &played, 300);
        assert!((50..=80).contains(&lag), "{lag} ms");
        assert!(correlation > 0.4, "{correlation}");
    }
    let (_, correlation) = delay(&speech(6.0, 99), &played, 300);
    assert!(correlation < 0.2, "{correlation}");
    // A goodbye ends its source.
    let mut goodbye = Vec::new();
    speakers[0].goodbye(start, &mut goodbye);
    listener.receive_rtcp(&goodbye, start);
    let left: Vec<u32> = listener.sources().map(|source| source.ssrc).collect();
    assert_eq!(left, [speakers[1].ssrc()]);
    // A source heard from no more goes after 30 s.
    let later = start + TICK * (voices[0].len() / HOP) as u32 + SOURCE_TIMEOUT;
    listener.play(later);
    assert_eq!(listener.sources().count(), 0);
}

#[test]
fn each_source_has_its_own_volume() {
    let start = Instant::now();
    let voices = [speech(2.0, 10), speech(2.0, 11)];
    // The packets of both, and who they are.
    let mut speakers: Vec<Media> = (0..2).map(|_| media(start)).collect();
    let ids = [speakers[0].ssrc(), speakers[1].ssrc()];
    let mut packets = Vec::new();
    for step in 0..voices[0].len() / HOP {
        let now = start + TICK * step as u32;
        for (speaker, voice) in speakers.iter_mut().zip(&voices) {
            let hop = voice.as_chunks::<HOP>().0[step];
            let packet = speaker.capture(&hop, now).map(<[u8]>::to_vec);
            packets.extend(packet.map(|packet| (now, packet)));
        }
    }
    // Quietly enough that both together are not cut off.
    let play = |volumes: Vec<(u32, f32)>| {
        let mut to = media(start);
        to.set_source_volumes(volumes);
        let (mut played, mut spoke) = (Vec::new(), [false; 2]);
        for step in 0..voices[0].len() / FRAME {
            let now = start + 2 * TICK * step as u32;
            for (_, packet) in packets
                .iter()
                .filter(|(at, _)| (now..now + 2 * TICK).contains(at))
            {
                to.receive_rtp(packet, now);
            }
            played.extend_from_slice(to.play(now));
            for (spoke, id) in spoke.iter_mut().zip(ids) {
                *spoke |= to.speaking(now).any(|ssrc| ssrc == id);
            }
        }
        (played, spoke)
    };
    let only = |of: usize, volume| play(vec![(ids[of], volume), (ids[1 - of], 0.0)]).0;
    let (first, second) = (only(0, 1.0), only(1, 1.0));
    assert!(testing::rms(&first) > 0.001 && testing::rms(&second) > 0.001);
    assert_ne!(first, second);
    let is_near = |played: &[f32], expected: &dyn Fn(usize) -> f32| {
        let mut all = played.iter().enumerate();
        all.all(|(at, sample)| (sample - expected(at).clamp(-1.0, 1.0)).abs() < 1e-5)
    };
    let of = |a: f32, b: f32| play(vec![(ids[0], a), (ids[1], b)]).0;
    assert!(is_near(&of(0.5, 2.0), &|at| first[at] * 0.5 + second[at] * 2.0));
    // Whoever is not named is played as they come, and so is everyone at first.
    let as_they_come = |at: usize| first[at] + second[at];
    assert!(is_near(&play(vec![(ids[0] ^ 1, 0.0)]).0, &as_they_come));
    assert!(is_near(&play(vec![(ids[0], 0.0)]).0, &|at| second[at]));
    // They speak also for whoever does not hear them.
    let (silence, spoke) = play(vec![(ids[0], 0.0), (ids[1], -3.0)]);
    assert!(silence.iter().all(|&sample| sample == 0.0));
    assert_eq!(spoke, [true; 2]);
    // It counts from the next frame on, also back to as they come.
    let mut to = media(start);
    let mut loud = [0.0; 3];
    for (at, volume) in [1.0, 0.0, 1.0].into_iter().enumerate() {
        let volumes = [(ids[0], volume), (ids[1], volume)];
        to.set_source_volumes(volumes.into_iter().filter(|it| it.1 != 1.0).collect());
        for step in at * 30..(at + 1) * 30 {
            let now = start + 2 * TICK * step as u32;
            for (_, packet) in packets
                .iter()
                .filter(|(at, _)| (now..now + 2 * TICK).contains(at))
            {
                to.receive_rtp(packet, now);
            }
            loud[at] += testing::rms(to.play(now));
        }
    }
    assert!(loud[0] > 0.0 && loud[1] == 0.0 && loud[2] > 0.0, "{loud:?}");
    // What makes no sense is taken for the nearest that does.
    assert_eq!(only(0, 9.0), only(0, MOST_SOURCE_VOLUME));
    assert_eq!(only(0, f32::NAN), silence);
}

#[test]
fn the_volume_applies_to_what_is_played() {
    let start = Instant::now();
    let packets = sent(&speech(2.0, 4), start);
    let play = |volume: Option<f32>| {
        let mut to = media(start);
        if let Some(volume) = volume {
            to.set_volume(volume);
        }
        let mut played = Vec::new();
        for (step, packet) in packets.iter().enumerate() {
            let now = start + 2 * TICK * step as u32;
            to.receive_rtp(packet, now);
            played.extend_from_slice(to.play(now));
        }
        played
    };
    let whole = play(None);
    assert!(testing::rms(&whole) > 0.001);
    let half: Vec<f32> = whole.iter().map(|sample| sample * 0.5).collect();
    assert_eq!(play(Some(0.5)), half);
    assert_eq!(play(Some(7.0)), whole);
    for none in [0.0, -1.0, f32::NAN] {
        assert!(play(Some(none)).iter().all(|&sample| sample == 0.0));
    }
}

#[test]
fn only_so_many_sources_are_taken() {
    let start = Instant::now();
    let mut listener = media(start);
    let input = speech(1.0, 12);
    for _ in 0..MAX_SOURCES + 4 {
        let mut speaker = media(start);
        for (step, hop) in input.as_chunks::<HOP>().0.iter().enumerate() {
            if let Some(packet) = speaker.capture(hop, start + TICK * step as u32) {
                let packet = packet.to_vec();
                listener.receive_rtp(&packet, start);
            }
        }
    }
    assert_eq!(listener.sources().count(), MAX_SOURCES);
}

/// An RTP packet of `ssrc`, with a payload that need not decode.
fn packet_of(ssrc: u32, sequence: u16) -> Vec<u8> {
    let header = Header {
        marker: false,
        payload_type: PAYLOAD_TYPE,
        sequence,
        timestamp: u32::from(sequence) * FRAME as u32,
        ssrc,
    };
    let mut packet = Vec::new();
    rtp::write(&header, &[], &[], Form::OneByte, &[0x08, 1, 2], &mut packet).expect("a packet");
    packet
}

#[test]
fn a_new_source_takes_the_place_of_one_that_paused() {
    let start = Instant::now();
    let mut listener = media(start);
    let ssrcs = |listener: &Media| {
        let mut ssrcs: Vec<u32> = listener.sources().map(|source| source.ssrc).collect();
        ssrcs.sort_unstable();
        ssrcs
    };
    for ssrc in 1..=MAX_SOURCES as u32 {
        listener.receive_rtp(&packet_of(ssrc, 1), start);
    }
    // All but the first speak on.
    let later = start + Duration::from_millis(1500);
    for ssrc in 2..=MAX_SOURCES as u32 {
        listener.receive_rtp(&packet_of(ssrc, 2), later);
    }
    // A newcomer waits until the first has paused for 2 s.
    listener.receive_rtp(&packet_of(100, 1), start + IDLE - TICK);
    assert_eq!(
        ssrcs(&listener),
        (1..=MAX_SOURCES as u32).collect::<Vec<_>>()
    );
    listener.receive_rtp(&packet_of(100, 1), start + IDLE);
    let mut expected: Vec<u32> = (2..=MAX_SOURCES as u32).collect();
    expected.push(100);
    assert_eq!(ssrcs(&listener), expected);
    // One that says goodbye frees its place at once, and is not brought back by its packets
    // still on the way, for 5 s.
    let at = start + IDLE;
    let mut goodbye = Vec::new();
    rtcp::write_goodbye(&mut goodbye, &[2], None).expect("a goodbye");
    listener.receive_rtcp(&goodbye, at);
    listener.receive_rtp(&packet_of(2, 3), at + GONE - TICK);
    assert!(!ssrcs(&listener).contains(&2));
    listener.receive_rtp(&packet_of(101, 1), at);
    assert!(ssrcs(&listener).contains(&101));
    assert_eq!(listener.sources().count(), MAX_SOURCES);
    let mut goodbye = Vec::new();
    rtcp::write_goodbye(&mut goodbye, &[3], None).expect("a goodbye");
    listener.receive_rtcp(&goodbye, at);
    listener.receive_rtp(&packet_of(3, 3), at + GONE);
    assert!(ssrcs(&listener).contains(&3)); // A goodbye that overtakes a source's first packet holds too.
    let mut goodbye = Vec::new();
    rtcp::write_goodbye(&mut goodbye, &[200], None).expect("a goodbye");
    listener.receive_rtcp(&goodbye, at + GONE);
    listener.receive_rtp(&packet_of(200, 1), at + GONE + TICK);
    assert!(!ssrcs(&listener).contains(&200));
}

#[test]
fn reports_have_blocks_only_on_sources_heard_since_the_last() {
    let start = Instant::now();
    let mut listener = media(start);
    let blocks = |listener: &mut Media, from: Instant| {
        let mut out = Vec::new();
        let at = (0..6000)
            .map(|step| from + TICK * step)
            .find(|&now| listener.poll_report(now, &mut out))
            .expect("a report");
        let Some(Ok(rtcp::Packet::ReceiverReport { reports, .. })) = rtcp::packets(&out).next()
        else {
            panic!("a receiver report");
        };
        (reports.map(|block| block.ssrc).collect::<Vec<_>>(), at)
    };
    listener.receive_rtp(&packet_of(7, 1), start);
    listener.receive_rtp(&packet_of(8, 1), start);
    let (first, at) = blocks(&mut listener, start);
    assert_eq!(first.len(), 2);
    listener.receive_rtp(&packet_of(8, 2), at);
    let (second, at) = blocks(&mut listener, at);
    assert_eq!(second, [8]);
    let (third, _) = blocks(&mut listener, at);
    assert!(third.is_empty());
}

#[test]
fn the_worst_loss_reported_counts() {
    let start = Instant::now();
    let mut media = media(start);
    let ssrc = media.ssrc();
    let report = |reporter: u32, fraction_lost: u8| {
        let block = ReportBlock {
            ssrc,
            fraction_lost,
            ..ReportBlock::default()
        };
        let mut out = Vec::new();
        rtcp::write_receiver_report(&mut out, reporter, &[block]).expect("a report");
        out
    };
    let (lossy, clean) = (report(1, 50), report(2, 0));
    media.receive_rtcp(&lossy, start);
    media.receive_rtcp(&clean, start + Duration::from_secs(1));
    assert_eq!(
        media.stats(start + Duration::from_secs(1)).fraction_lost,
        Some(50)
    );
    // A listener's later report replaces its own.
    media.receive_rtcp(&report(1, 20), start + 2 * Duration::from_secs(1));
    assert_eq!(
        media
            .stats(start + 2 * Duration::from_secs(1))
            .fraction_lost,
        Some(20)
    );
    // Each counts for 10 s.
    let at = start + 2 * Duration::from_secs(1) + LOSS_WINDOW;
    assert_eq!(media.stats(at - TICK).fraction_lost, Some(20));
    assert_eq!(media.stats(at).fraction_lost, None);
}

#[test]
fn opus_is_told_the_loss_until_the_reports_stop_counting() {
    let start = Instant::now();
    let mut media = media(start);
    let told = |media: &Media| media.sender.encoder.packet_loss().expect("the loss");
    let frame = |media: &mut Media, at: Instant| {
        media.capture(&[0.0; HOP], at);
        media.capture(&[0.0; HOP], at);
    };
    frame(&mut media, start);
    assert_eq!(told(&media), 5);
    let ssrc = media.ssrc();
    let block = |fraction_lost| ReportBlock {
        ssrc,
        fraction_lost,
        ..ReportBlock::default()
    };
    let mut report = Vec::new();
    rtcp::write_receiver_report(&mut report, 1, &[block(128)]).expect("a report");
    media.receive_rtcp(&report, start);
    frame(&mut media, start);
    assert_eq!(told(&media), 50);
    // None lost is told as 1%.
    let mut report = Vec::new();
    rtcp::write_receiver_report(&mut report, 1, &[block(0)]).expect("a report");
    media.receive_rtcp(&report, start);
    frame(&mut media, start);
    assert_eq!(told(&media), 1);
    // With no report since, after 10 s it is back to 5%.
    frame(&mut media, start + LOSS_WINDOW - TICK);
    assert_eq!(told(&media), 1);
    frame(&mut media, start + LOSS_WINDOW);
    assert_eq!(told(&media), 5);
}

#[test]
fn sender_reports_time_the_stream() {
    let start = Instant::now();
    let mut media = media(start);
    let voice = speech(4.0, 21);
    let mut last = None;
    for (step, hop) in voice.as_chunks::<HOP>().0.iter().enumerate() {
        let now = start + TICK * step as u32;
        if let Some(packet) = media.capture(hop, now) {
            last = Some((
                rtp::Packet::parse(packet).expect("RTP").header.timestamp,
                now,
            ));
        }
        let mut out = Vec::new();
        if !media.poll_report(now, &mut out) {
            continue;
        }
        let Some(Ok(rtcp::Packet::SenderReport { info, .. })) = rtcp::packets(&out).next() else {
            panic!("a sender report");
        };
        // The packet's first sample was taken a frame and the suppressor's 10 ms before it
        // went.
        let (timestamp, at) = last.expect("a packet before");
        let since = now - at + Duration::from_millis(30);
        let expected = timestamp.wrapping_add((since.as_micros() * 48 / 1000) as u32);
        assert_eq!(info.rtp_timestamp, expected);
        // And the clock is the wall clock given.
        let unix = Duration::from_secs(1_800_000_000) + (now - start);
        assert_eq!(info.ntp, NtpTime::from_unix(unix));
        return;
    }
    panic!("no report");
}

#[test]
fn sender_reports_go_on_for_two_intervals_after_the_voice() {
    let start = Instant::now();
    let mut media = media(start);
    let voice = speech(2.0, 22);
    let hops = voice.as_chunks::<HOP>().0;
    let mut step = 0;
    // Speech until a packet goes, then muted.
    loop {
        let sent = media
            .capture(&hops[step], start + TICK * step as u32)
            .is_some();
        step += 1;
        if sent {
            break;
        }
    }
    media.set_muted(true);
    let mut kinds = Vec::new();
    // A minute holds them, whatever the intervals drawn.
    while kinds.len() < 4 && step < 6000 {
        let now = start + TICK * step as u32;
        media.capture(&hops[step % hops.len()], now);
        let mut out = Vec::new();
        if media.poll_report(now, &mut out) {
            let first = rtcp::packets(&out).next().expect("a packet").expect("RTCP");
            kinds.push(matches!(first, rtcp::Packet::SenderReport { .. }));
        }
        step += 1;
    }
    // A sender for two intervals after its last packet (RFC 3550 §6.3.8).
    assert_eq!(kinds, [true, true, false, false]);
}

#[test]
fn names_are_in_base64() {
    // RFC 4648 §10: each prefix of "foobar".
    let vectors = [
        "", "Zg==", "Zm8=", "Zm9v", "Zm9vYg==", "Zm9vYmE=", "Zm9vYmFy",
    ];
    for (length, text) in vectors.into_iter().enumerate() {
        assert_eq!(base64(&b"foobar"[..length]), text);
    }
    // The last two letters of the alphabet.
    assert_eq!(base64(&[0xfb, 0xff]), "+/8=");
}

#[test]
fn packets_that_are_not_others_voice_are_dropped() {
    let start = Instant::now();
    let mut listener = media(start);
    let write = |payload_type, ssrc, payload: &[u8]| {
        let header = Header {
            marker: true,
            payload_type,
            sequence: 1,
            timestamp: 960,
            ssrc,
        };
        let mut packet = Vec::new();
        rtp::write(&header, &[], &[], Form::OneByte, payload, &mut packet).expect("a packet");
        packet
    };
    let own = write(PAYLOAD_TYPE, listener.ssrc(), &[0x08, 1, 2]);
    let other_type = write(0, 7, &[0x08, 1, 2]);
    let empty = write(PAYLOAD_TYPE, 7, &[]);
    for packet in [own, other_type, empty, vec![0x80, 111], vec![]] {
        listener.receive_rtp(&packet, start);
    }
    assert_eq!(listener.sources().count(), 0);
}

/// How far down A hears the echo of its voice, in dB, in the seconds of 20 that `over` says,
/// with B's volume set by the second. A speaks; B's microphone hears B's speakers, half as
/// loud and 50 ms later, and nothing else.
fn echo_reduction(over: std::ops::Range<usize>, volume: impl Fn(usize) -> f32) -> f32 {
    let mut call = steady(20);
    let input = speech(20.0, 13);
    let echo_delay = 50 * 48;
    let mut echo = Vec::new();
    for hop in input.as_chunks::<HOP>().0 {
        let at = call.step as usize * HOP;
        call.b.set_volume(volume(at / SECOND));
        let mut b_mic = [0.0; HOP];
        for (i, sample) in b_mic.iter_mut().enumerate() {
            let played = (at + i)
                .checked_sub(echo_delay)
                .and_then(|n| call.b_played.get(n));
            *sample = 0.5 * played.copied().unwrap_or(0.0);
        }
        echo.extend_from_slice(&b_mic);
        call.tick(hop, &b_mic);
    }
    let over = over.start * SECOND..over.end * SECOND;
    let heard = testing::power(&call.a_played[over.clone()]);
    testing::db(testing::power(&echo[over]) / heard.max(1e-12))
}

#[test]
fn echo_is_taken_out() {
    // Over the last 8 s, once the canceller has settled, what A hears of it is a whisper.
    let reduction = echo_reduction(12..20, |_| 1.0);
    assert!(reduction > 30.0, "{reduction} dB");
}

#[test]
fn a_change_of_the_volume_lets_no_echo_through() {
    let reduction = echo_reduction(
        16..18,
        |second| if (12..16).contains(&second) { 0.1 } else { 1.0 },
    );
    assert!(reduction > 30.0, "{reduction} dB");
}

#[test]
fn garbage_never_panics() {
    let mut call = steady(20);
    call.run(&speech(6.0, 14));
    let packets = call.a_packets.clone();
    let reports: Vec<Vec<u8>> = call.a_reports.iter().map(|(_, r)| r.clone()).collect();
    let mut rng = Rng(15);
    let mut now = call.now();
    for i in 0..20_000 {
        let rtp = rng.mutate(&packets[i % packets.len()]);
        call.b.receive_rtp(&rtp, now);
        let rtcp = rng.mutate(&reports[i % reports.len()]);
        call.b.receive_rtcp(&rtcp, now);
        if i % 4 == 0 {
            now += Duration::from_millis(20);
            assert!(call.b.play(now).iter().all(|sample| sample.abs() <= 1.0));
        }
    }
    assert!(call.b.sources().count() <= MAX_SOURCES);
}

/// What a call costs: one stream sent and five played, with the processing, per second of
/// audio. `cargo test -p duydas-voice --release -- --ignored --nocapture media::`.
#[test]
#[ignore = "a measurement"]
fn cost_of_a_call() {
    let start = Instant::now();
    let mut listener = media(start);
    let mut speakers: Vec<Media> = (0..5).map(|_| media(start)).collect();
    let voices: Vec<Vec<f32>> = (0..5).map(|seed| speech(30.0, 20 + seed)).collect();
    let mine = speech(30.0, 30);
    // The others' packets, made beforehand: only the listener's work is timed.
    let mut incoming: Vec<Vec<Vec<u8>>> = vec![Vec::new(); mine.len() / HOP];
    for (speaker, voice) in speakers.iter_mut().zip(&voices) {
        for (step, hop) in voice.as_chunks::<HOP>().0.iter().enumerate() {
            if let Some(packet) = speaker.capture(hop, start + TICK * step as u32) {
                incoming[step].push(packet.to_vec());
            }
        }
    }
    let mut busy = Duration::ZERO;
    let mut worst = Duration::ZERO;
    for (step, hop) in mine.as_chunks::<HOP>().0.iter().enumerate() {
        let now = start + TICK * step as u32;
        let began = Instant::now();
        for packet in &incoming[step] {
            listener.receive_rtp(packet, now);
        }
        if step % 2 == 0 {
            std::hint::black_box(listener.play(now));
        }
        std::hint::black_box(listener.capture(hop, now));
        let took = began.elapsed();
        busy += took;
        worst = worst.max(took);
    }
    let audio = Duration::from_millis(10) * (mine.len() / HOP) as u32;
    eprintln!(
        "one stream sent and five played: {:.2}% of one core, the worst 10 ms step {:?}",
        100.0 * busy.as_secs_f64() / audio.as_secs_f64(),
        worst
    );
}

/// What is left of a room's noise is not a voice, and a quiet voice is one.
#[test]
fn only_what_is_loud_enough_is_a_voice() {
    let frame = |decibels: f32| [10.0f32.powf(decibels / 20.0); FRAME];
    for (decibels, is_voice) in [(-60.0, false), (-51.0, false), (-49.0, true), (-10.0, true)] {
        assert_eq!(is_loud(&frame(decibels)), is_voice, "{decibels}");
    }
}
