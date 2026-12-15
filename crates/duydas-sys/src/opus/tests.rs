use super::*;
use std::f32::consts::TAU;

/// 20 ms, the frame calls use.
const FRAME: usize = RATE as usize / 50;

/// A deterministic xorshift generator.
struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
}

/// Something like a voiced vowel: harmonics of a gliding pitch, shaped by two formants and
/// spoken at four syllables a second, over a little noise.
fn speech(seconds: f32) -> Vec<f32> {
    let n = (seconds * RATE as f32) as usize;
    let mut rng = Rng(0x2545_f491);
    let mut phase = 0.0f32;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let pitch = 140.0 + 40.0 * (TAU * 0.7 * t).sin();
            phase = (phase + TAU * pitch / RATE as f32) % TAU;
            let syllable = 0.5 + 0.5 * (TAU * 4.0 * t).sin();
            let voiced: f32 = (1..=20)
                .map(|h| {
                    let f = pitch * h as f32;
                    let formants = (-((f - 700.0) / 300.0).powi(2)).exp()
                        + 0.6 * (-((f - 1800.0) / 400.0).powi(2)).exp()
                        + 0.1;
                    formants * (phase * h as f32).sin() / h as f32
                })
                .sum();
            let hiss = (rng.next() as f32 / u32::MAX as f32 - 0.5) * 0.02;
            0.3 * syllable * voiced + hiss
        })
        .collect()
}

/// Interleaved tones, one per channel.
fn tones(frequencies: &[f32], seconds: f32) -> Vec<f32> {
    let n = (seconds * RATE as f32) as usize;
    (0..n)
        .flat_map(|i| {
            frequencies
                .iter()
                .map(move |f| 0.3 * (TAU * f * i as f32 / RATE as f32).sin())
        })
        .collect()
}

/// The power of one frequency in the samples (Goertzel).
fn power(samples: &[f32], frequency: f32) -> f32 {
    let coefficient = 2.0 * (TAU * frequency / RATE as f32).cos();
    let (mut s1, mut s2) = (0.0f32, 0.0f32);
    for &x in samples {
        let s = x + coefficient * s1 - s2;
        s2 = s1;
        s1 = s;
    }
    (s1 * s1 + s2 * s2 - coefficient * s1 * s2) / samples.len() as f32
}

fn encoder(channels: Channels, bitrate: u32) -> Encoder {
    let mut encoder = Encoder::new(channels, Application::Voip).expect("an encoder");
    encoder.set_bitrate(bitrate).expect("a bitrate");
    encoder
}

fn encode(encoder: &mut Encoder, pcm: &[f32], frame: usize) -> Vec<Vec<u8>> {
    let mut packet = [0u8; MAX_PACKET];
    pcm.chunks_exact(frame * encoder.channels().count())
        .map(|frame| {
            let len = encoder.encode(frame, &mut packet).expect("a packet");
            packet[..len].to_vec()
        })
        .collect()
}

fn decode(decoder: &mut Decoder, packets: &[Vec<u8>]) -> Vec<f32> {
    let mut pcm = vec![0.0; MAX_FRAME * decoder.channels().count()];
    let mut out = Vec::new();
    for packet in packets {
        let samples = decoder.decode(packet, &mut pcm).expect("a frame");
        out.extend_from_slice(&pcm[..samples * decoder.channels().count()]);
    }
    out
}

#[test]
fn the_vendored_libopus_is_linked() {
    let vendored = include_str!("../../vendor/opus/package_version");
    let vendored = vendored
        .trim()
        .trim_start_matches("PACKAGE_VERSION=")
        .trim_matches('"');
    assert_eq!(version(), format!("libopus {vendored}"));
}

#[test]
fn tones_come_back_as_they_went() {
    for (channels, frequencies) in [
        (Channels::Mono, &[997.0][..]),
        (Channels::Stereo, &[997.0, 1499.0][..]),
    ] {
        let mut encoder = encoder(channels, 64_000);
        let mut decoder = Decoder::new(channels).expect("a decoder");
        let decoded = decode(
            &mut decoder,
            &encode(&mut encoder, &tones(frequencies, 1.0), FRAME),
        );
        let tail = &decoded[decoded.len() / 2..];
        for (side, &tone) in frequencies.iter().enumerate() {
            let samples: Vec<f32> = tail
                .iter()
                .skip(side)
                .step_by(channels.count())
                .copied()
                .collect();
            let at_tone = power(&samples, tone);
            for other in [440.0, 997.0, 1499.0, 3000.0]
                .into_iter()
                .filter(|&f| f != tone)
            {
                assert!(
                    at_tone > 100.0 * power(&samples, other),
                    "{channels:?}, side {side}: {at_tone} at {tone} Hz, {} at {other} Hz",
                    power(&samples, other)
                );
            }
        }
    }
}

#[test]
fn lost_frames_are_recovered_from_the_next_packet() {
    let mut encoder = encoder(Channels::Mono, 32_000);
    encoder.set_signal(Signal::Voice).expect("a signal");
    encoder.set_inband_fec(true).expect("FEC");
    encoder.set_packet_loss(10).expect("a loss rate");
    let packets = encode(&mut encoder, &speech(10.0), FRAME);
    let with_fec = packets
        .iter()
        .filter(|p| Packet::parse(p).expect("a packet").fec)
        .count();
    assert!(
        with_fec > packets.len() * 3 / 4,
        "{with_fec} of {} carry FEC",
        packets.len()
    );

    // Every 23rd frame lost, against what the decoder gives with every packet.
    let reference = decode(
        &mut Decoder::new(Channels::Mono).expect("a decoder"),
        &packets,
    );
    let lost = |i: usize| i % 23 == 10 && i + 1 < packets.len();
    let snr = |recover: bool| {
        let mut decoder = Decoder::new(Channels::Mono).expect("a decoder");
        let mut pcm = vec![0.0; MAX_FRAME];
        let mut gap = vec![0.0; FRAME];
        let (mut signal, mut error) = (0.0f32, 0.0f32);
        for (i, packet) in packets.iter().enumerate() {
            if lost(i) {
                continue;
            }
            if i > 0 && lost(i - 1) {
                let n = if recover {
                    decoder.recover(packet, &mut gap)
                } else {
                    decoder.conceal(&mut gap)
                };
                assert_eq!(n, Ok(FRAME));
                let expected = &reference[(i - 1) * FRAME..i * FRAME];
                signal += expected.iter().map(|x| x * x).sum::<f32>();
                error += expected
                    .iter()
                    .zip(&gap)
                    .map(|(x, y)| (x - y).powi(2))
                    .sum::<f32>();
            }
            decoder.decode(packet, &mut pcm).expect("a frame");
        }
        10.0 * (signal / error).log10()
    };
    let (recovered, concealed) = (snr(true), snr(false));
    assert!(
        recovered > 8.0 && recovered > concealed + 5.0,
        "recovered at {recovered:.1} dB, concealed at {concealed:.1} dB"
    );
}

#[test]
fn settings_read_back() {
    let mut encoder = Encoder::new(Channels::Stereo, Application::Audio).expect("an encoder");
    encoder.set_bitrate(24_000).expect("a bitrate");
    encoder.set_vbr(false).expect("CBR");
    encoder.set_complexity(7).expect("a complexity");
    encoder.set_inband_fec(true).expect("FEC");
    encoder.set_packet_loss(15).expect("a loss rate");
    encoder.set_dtx(true).expect("DTX");
    encoder.set_signal(Signal::Music).expect("a signal");
    encoder
        .set_max_bandwidth(Bandwidth::Wide)
        .expect("a bandwidth");
    assert_eq!(encoder.bitrate(), Ok(24_000));
    assert_eq!(encoder.vbr(), Ok(false));
    assert_eq!(encoder.complexity(), Ok(7));
    assert_eq!(encoder.inband_fec(), Ok(true));
    assert_eq!(encoder.packet_loss(), Ok(15));
    assert_eq!(encoder.dtx(), Ok(true));
    assert_eq!(encoder.signal(), Ok(Signal::Music));
    assert_eq!(encoder.max_bandwidth(), Ok(Bandwidth::Wide));
    assert_eq!(encoder.channels(), Channels::Stereo);
    assert!(
        encoder
            .lookahead()
            .is_ok_and(|samples| samples > 0 && samples < FRAME)
    );
    assert_eq!(encoder.set_complexity(11), Err(Error::BadArgument));
    assert_eq!(encoder.set_packet_loss(101), Err(Error::BadArgument));
}

#[test]
fn a_constant_bitrate_fills_every_packet() {
    let mut encoder = encoder(Channels::Mono, 32_000);
    encoder.set_vbr(false).expect("CBR");
    for packet in encode(&mut encoder, &speech(1.0), FRAME) {
        assert_eq!(packet.len(), 32_000 / 8 / 50);
    }
}

#[test]
fn silence_is_sent_rarely_with_dtx() {
    let mut encoder = encoder(Channels::Mono, 32_000);
    encoder.set_dtx(true).expect("DTX");
    let packets = encode(&mut encoder, &vec![0.0; RATE as usize], FRAME);
    assert!(encoder.in_dtx().expect("the DTX state"));
    let sent = packets[packets.len() / 2..]
        .iter()
        .filter(|p| p.len() > 2)
        .count();
    assert!(
        sent * 10 < packets.len() / 2,
        "{sent} of the last {} sent",
        packets.len() / 2
    );
    let decoded = decode(
        &mut Decoder::new(Channels::Mono).expect("a decoder"),
        &packets,
    );
    assert_eq!(decoded.len(), RATE as usize);
    assert!(decoded.iter().all(|x| x.abs() < 0.01));
}

#[test]
fn packets_are_described_before_they_are_decoded() {
    // 40 ms: one SILK frame for speech in mono capped at wideband; two CELT frames in stereo at
    // low delay, whose frames are 20 ms at most.
    let mut speaker = encoder(Channels::Mono, 24_000);
    speaker.set_signal(Signal::Voice).expect("a signal");
    speaker
        .set_max_bandwidth(Bandwidth::Wide)
        .expect("a bandwidth");
    let mut low_delay = Encoder::new(Channels::Stereo, Application::LowDelay).expect("an encoder");
    low_delay.set_bitrate(96_000).expect("a bitrate");
    let cases = [
        (
            &mut speaker,
            speech(0.4),
            1,
            Channels::Mono,
            Bandwidth::Wide,
        ),
        (
            &mut low_delay,
            tones(&[440.0, 660.0], 0.4),
            2,
            Channels::Stereo,
            Bandwidth::Full,
        ),
    ];
    for (encoder, audio, frames, channels, bandwidth) in cases {
        let packets = encode(encoder, &audio, FRAME * 2);
        let mut decoder = Decoder::new(Channels::Mono).expect("a decoder");
        let mut pcm = vec![0.0; MAX_FRAME];
        for packet in &packets[2..] {
            let info = Packet::parse(packet).expect("a packet");
            assert_eq!(info.samples, FRAME * 2);
            assert_eq!(info.frames, frames, "{packet:02x?}");
            assert_eq!(info.channels, channels);
            assert_eq!(info.bandwidth, bandwidth, "{packet:02x?}");
            assert_eq!(decoder.decode(packet, &mut pcm), Ok(FRAME * 2));
            assert_eq!(decoder.last_duration(), Ok(FRAME * 2));
        }
    }
}

#[test]
fn bad_input_is_refused() {
    let mut encoder = encoder(Channels::Stereo, 32_000);
    let mut packet = [0u8; MAX_PACKET];
    assert_eq!(
        encoder.encode(&[0.0; 200], &mut packet),
        Err(Error::BadArgument)
    );
    assert_eq!(
        encoder.encode(&[0.0; 2 * FRAME + 1], &mut packet),
        Err(Error::BadArgument)
    );
    let long = encode(&mut encoder, &tones(&[440.0, 440.0], 0.06), FRAME * 3);
    let mut decoder = Decoder::new(Channels::Stereo).expect("a decoder");
    let mut short = vec![0.0; 2 * FRAME];
    assert_eq!(
        decoder.decode(&long[0], &mut short),
        Err(Error::BufferTooSmall)
    );
    assert_eq!(decoder.decode(&[], &mut short), Err(Error::InvalidPacket));
    assert_eq!(decoder.recover(&[], &mut short), Err(Error::InvalidPacket));
    assert_eq!(decoder.conceal(&mut short[..200]), Err(Error::BadArgument));
    assert_eq!(Packet::parse(&[]), Err(Error::InvalidPacket));
    // Code 3 (frames counted in the second byte) with no second byte, and with a count of
    // none; code 1 (two frames of the same length) with an odd length left for them.
    for bad in [&[0x03][..], &[0x83, 0x00], &[0x81, 0x00]] {
        assert_eq!(Packet::parse(bad), Err(Error::InvalidPacket), "{bad:02x?}");
        assert_eq!(
            decoder.decode(bad, &mut short),
            Err(Error::InvalidPacket),
            "{bad:02x?}"
        );
    }
}

#[test]
fn a_reset_starts_the_stream_over() {
    let audio = speech(0.5);
    let mut fresh = encoder(Channels::Mono, 24_000);
    let first = encode(&mut fresh, &audio, FRAME);
    let mut used = encoder(Channels::Mono, 24_000);
    encode(&mut used, &tones(&[300.0], 0.3), FRAME);
    used.reset().expect("a reset");
    assert_eq!(encode(&mut used, &audio, FRAME), first);

    let mut decoder = Decoder::new(Channels::Mono).expect("a decoder");
    let once = decode(&mut decoder, &first);
    decoder.reset().expect("a reset");
    assert_eq!(decode(&mut decoder, &first), once);
}

#[test]
fn coders_move_between_threads() {
    let mut encoder = encoder(Channels::Mono, 24_000);
    let decoder = Decoder::new(Channels::Mono).expect("a decoder");
    let packets = std::thread::spawn(move || encode(&mut encoder, &speech(0.2), FRAME))
        .join()
        .expect("the encoding thread");
    let decoded = std::thread::spawn(move || {
        let mut decoder = decoder;
        decode(&mut decoder, &packets)
    })
    .join()
    .expect("the decoding thread");
    assert_eq!(decoded.len(), RATE as usize / 5);
}

#[test]
fn any_bytes_are_decoded_or_refused() {
    let mut encoder = encoder(Channels::Stereo, 64_000);
    let mut seeds = encode(&mut encoder, &speech(0.5).repeat(2), FRAME);
    let mut short = Encoder::new(Channels::Mono, Application::LowDelay).expect("an encoder");
    seeds.extend(encode(&mut short, &speech(0.1), FRAME / 4));
    let mut rng = Rng(0x9e37_79b9);
    let mut decoder = Decoder::new(Channels::Stereo).expect("a decoder");
    let mut pcm = vec![0.0; 2 * MAX_FRAME];
    let mut decoded = 0;
    for round in 0..50_000 {
        let mut packet = seeds[rng.next() as usize % seeds.len()].clone();
        if round % 10 == 0 {
            packet = (0..1 + rng.next() % 64).map(|_| rng.next() as u8).collect();
        }
        for _ in 0..1 + rng.next() % 4 {
            let at = rng.next() as usize % packet.len();
            packet[at] = rng.next() as u8;
        }
        match rng.next() % 4 {
            0 => packet.truncate(1 + rng.next() as usize % packet.len()),
            1 => packet.extend((0..rng.next() % 16).map(|_| rng.next() as u8)),
            _ => {}
        }
        let info = Packet::parse(&packet);
        if round % 3 == 0 {
            // A lost frame of 10, 20, 40 or 60 ms, recovered from whatever came next.
            let lost = [FRAME / 2, FRAME, 2 * FRAME, 3 * FRAME][rng.next() as usize % 4];
            match decoder.recover(&packet, &mut pcm[..2 * lost]) {
                Ok(samples) => {
                    assert_eq!(samples, lost, "{packet:02x?}");
                    assert!(
                        pcm[..2 * lost].iter().all(|x| x.is_finite()),
                        "{packet:02x?}"
                    );
                }
                Err(Error::InvalidPacket) => {}
                Err(other) => panic!("{other} recovering from {packet:02x?}"),
            }
        }
        match decoder.decode(&packet, &mut pcm) {
            Ok(samples) => {
                decoded += 1;
                assert_eq!(info.map(|info| info.samples), Ok(samples), "{packet:02x?}");
                assert!(
                    pcm[..2 * samples].iter().all(|x| x.is_finite()),
                    "{packet:02x?}"
                );
            }
            Err(Error::InvalidPacket) => {
                assert_eq!(info, Err(Error::InvalidPacket), "{packet:02x?}");
            }
            Err(other) => panic!("{other} for {packet:02x?}"),
        }
    }
    assert!(decoded > 10_000, "only {decoded} decoded");
}
