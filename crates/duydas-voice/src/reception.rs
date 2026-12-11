//! What a receiver keeps of one source: sequence numbers extended past their wrap, losses and
//! interarrival jitter, as RFC 3550's appendix A computes them, for its reports.

use std::time::{Duration, Instant};

use crate::rtcp::{NtpTime, ReportBlock};

/// A jump this far ahead is a gap of lost packets (A.1's `MAX_DROPOUT`).
const DROPOUT: u16 = 3000;
/// A packet this far behind is late, not a restart (A.1's `MAX_MISORDER`).
const MISORDER: u16 = 100;
/// Extended sequence numbers start here, so that a packet from before the first one stays
/// positive.
const ORIGIN: u64 = 1 << 32;

/// A packet's place in its source's stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sequence {
    /// Its sequence number, extended by the times it wrapped. It counts from 2^32, so that a
    /// packet from before the first stays positive: only differences between packets mean
    /// anything. Reports carry the low 32 bits, as RFC 3550 does.
    pub extended: u64,
    /// The source started its numbering over with this packet: what was held of it is stale.
    pub restarted: bool,
}

/// One source's reception.
#[derive(Debug, Clone)]
pub struct Reception {
    ssrc: u32,
    clock_rate: u32,
    /// The first and the highest extended sequence numbers.
    base: u64,
    max: u64,
    started: bool,
    /// After a jump, the number that would confirm a restart (A.1's `bad_seq`).
    bad: Option<u16>,
    received: u64,
    expected_prior: u64,
    received_prior: u64,
    /// When arrival times are counted from.
    origin: Option<Instant>,
    transit: Option<u32>,
    /// The jitter in timestamp units, times 16 (A.8).
    jitter: u64,
    /// The last sender report: the middle of its NTP time, and when it came.
    last_sr: Option<(u32, Instant)>,
}

impl Reception {
    /// A source whose RTP clock runs at `clock_rate`.
    pub fn new(ssrc: u32, clock_rate: u32) -> Self {
        Self {
            ssrc,
            clock_rate,
            base: 0,
            max: 0,
            started: false,
            bad: None,
            received: 0,
            expected_prior: 0,
            received_prior: 0,
            origin: None,
            transit: None,
            jitter: 0,
            last_sr: None,
        }
    }

    fn restart(&mut self, sequence: u16) {
        self.base = ORIGIN + u64::from(sequence);
        self.max = self.base;
        self.bad = None;
        self.received = 0;
        self.expected_prior = 0;
        self.received_prior = 0;
        self.transit = None;
    }

    /// Takes in a packet that arrived `now`. None: a jump that the next packet must confirm
    /// before the source counts as restarted; such a packet is not used (A.1).
    pub fn receive(&mut self, sequence: u16, timestamp: u32, now: Instant) -> Option<Sequence> {
        let mut restarted = false;
        let extended = if !self.started {
            self.started = true;
            self.restart(sequence);
            self.base
        } else {
            let highest = self.max as u16;
            let ahead = sequence.wrapping_sub(highest);
            if ahead < DROPOUT {
                self.max += u64::from(ahead);
                self.max
            } else if u32::from(ahead) <= (1 << 16) - u32::from(MISORDER) {
                // A jump too far to be a gap: a restart once the next packet follows it.
                if self.bad == Some(sequence) {
                    self.restart(sequence);
                    restarted = true;
                    self.base
                } else {
                    self.bad = Some(sequence.wrapping_add(1));
                    return None;
                }
            } else {
                // Late, or a duplicate.
                self.max - u64::from(highest.wrapping_sub(sequence))
            }
        };
        self.received += 1;
        self.jitter(timestamp, now);
        Some(Sequence {
            extended,
            restarted,
        })
    }

    /// A.8: the mean deviation of the difference in transit times, smoothed by 1/16.
    fn jitter(&mut self, timestamp: u32, now: Instant) {
        let origin = *self.origin.get_or_insert(now);
        let elapsed = now.saturating_duration_since(origin);
        let arrival = (elapsed.as_nanos() * u128::from(self.clock_rate) / 1_000_000_000) as u32;
        let transit = arrival.wrapping_sub(timestamp);
        if let Some(last) = self.transit.replace(transit) {
            let d = u64::from((transit.wrapping_sub(last) as i32).unsigned_abs());
            self.jitter = self.jitter + d - ((self.jitter + 8) >> 4);
        }
    }

    /// Takes in the source's sender report, whose time the next reports echo.
    pub fn sender_report(&mut self, ntp: NtpTime, now: Instant) {
        self.last_sr = Some((ntp.middle(), now));
    }

    /// The interarrival jitter.
    pub fn jitter_time(&self) -> Duration {
        Duration::from_nanos((self.jitter >> 4) * 1_000_000_000 / u64::from(self.clock_rate.max(1)))
    }

    /// Packets expected from the source and not received; duplicates count against it.
    pub fn lost(&self) -> i64 {
        if !self.started {
            return 0;
        }
        (self.max - self.base + 1) as i64 - self.received as i64
    }

    /// The report block on the source, which starts the next interval (A.3).
    pub fn report(&mut self, now: Instant) -> ReportBlock {
        let expected = if self.started {
            self.max - self.base + 1
        } else {
            0
        };
        let expected_interval = expected - self.expected_prior;
        let received_interval = self.received - self.received_prior;
        self.expected_prior = expected;
        self.received_prior = self.received;
        let lost_interval = expected_interval as i64 - received_interval as i64;
        let fraction_lost = if expected_interval == 0 || lost_interval <= 0 {
            0
        } else {
            ((lost_interval << 8) / expected_interval as i64).min(255) as u8
        };
        let (last_sr, delay_since_last_sr) = match self.last_sr {
            Some((middle, at)) => {
                let held = now.saturating_duration_since(at);
                (middle, ((held.as_nanos() << 16) / 1_000_000_000) as u32)
            }
            None => (0, 0),
        };
        ReportBlock {
            ssrc: self.ssrc,
            fraction_lost,
            cumulative_lost: self.lost().clamp(-0x80_0000, 0x7F_FFFF) as i32,
            highest_sequence: (self.max - ORIGIN.min(self.max)) as u32,
            jitter: (self.jitter >> 4) as u32,
            last_sr,
            delay_since_last_sr,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: u32 = 960;
    const TICK: Duration = Duration::from_millis(20);

    fn run(reception: &mut Reception, start: Instant, sequences: &[u16]) -> Vec<Option<u64>> {
        sequences
            .iter()
            .enumerate()
            .map(|(i, &sequence)| {
                let timestamp = u32::from(sequence).wrapping_mul(FRAME);
                let now = start + TICK * i as u32;
                reception
                    .receive(sequence, timestamp, now)
                    .map(|got| got.extended - ORIGIN)
            })
            .collect()
    }

    #[test]
    fn sequence_numbers_are_extended_past_the_wrap() {
        let start = Instant::now();
        let mut reception = Reception::new(7, 48_000);
        let got = run(&mut reception, start, &[65534, 65535, 0, 1, 65535, 3]);
        assert_eq!(
            got,
            [
                Some(65534),
                Some(65535),
                Some(65536),
                Some(65537),
                Some(65535),
                Some(65539)
            ]
        );
        // 6 received, one of them twice, from 65534 to 65539: 65538 is lost, the duplicate
        // makes up for it.
        assert_eq!(reception.lost(), 0);
        let report = reception.report(start);
        assert_eq!(report.highest_sequence, 65539);
        assert_eq!(report.ssrc, 7);
    }

    #[test]
    fn losses_are_reported_by_interval() {
        let start = Instant::now();
        let mut reception = Reception::new(1, 48_000);
        let sequences: Vec<u16> = (0..100).filter(|n| n % 10 != 3).collect();
        run(&mut reception, start, &sequences);
        let report = reception.report(start);
        // 99 is the highest: 100 expected, 90 received.
        assert_eq!(report.cumulative_lost, 10);
        assert_eq!(u32::from(report.fraction_lost), (10 << 8) / 100);
        // Nothing since: no loss in the new interval.
        assert_eq!(reception.report(start).fraction_lost, 0);
    }

    #[test]
    fn a_hundred_behind_is_a_jump_and_ninety_nine_is_late() {
        let start = Instant::now();
        let mut jump = Reception::new(1, 48_000);
        run(&mut jump, start, &[1000]);
        assert_eq!(jump.receive(900, 0, start), None);
        let mut late = Reception::new(1, 48_000);
        run(&mut late, start, &[1000]);
        let got = late.receive(901, 0, start).expect("late");
        assert_eq!(got.extended - ORIGIN, 901);
    }

    #[test]
    fn a_restart_needs_the_packet_after_the_jump() {
        let start = Instant::now();
        let mut reception = Reception::new(1, 48_000);
        run(&mut reception, start, &[10, 11, 12]);
        assert_eq!(reception.receive(30_000, 0, start), None);
        assert_eq!(reception.receive(40_000, 0, start), None);
        let confirmed = reception.receive(40_001, FRAME, start).expect("a restart");
        assert!(confirmed.restarted);
        assert_eq!(confirmed.extended - ORIGIN, 40_001);
        assert_eq!(reception.lost(), 0);
        // A late packet is not a jump.
        let late = reception.receive(39_950, 0, start).expect("late");
        assert!(!late.restarted);
    }

    #[test]
    fn steady_packets_have_no_jitter_and_uneven_ones_do() {
        let start = Instant::now();
        let mut steady = Reception::new(1, 48_000);
        let sequences: Vec<u16> = (0..500).collect();
        run(&mut steady, start, &sequences);
        assert_eq!(steady.report(start).jitter, 0);
        // Every other packet 10 ms late: each transit differs from the last by 480 units, to
        // which the estimate converges.
        let mut uneven = Reception::new(1, 48_000);
        for n in 0..500u16 {
            let late = if n % 2 == 1 {
                Duration::from_millis(10)
            } else {
                Duration::ZERO
            };
            uneven.receive(n, u32::from(n) * FRAME, start + TICK * u32::from(n) + late);
        }
        let jitter = uneven.report(start).jitter;
        assert!((470..=480).contains(&jitter), "{jitter}");
        assert!(
            uneven.jitter_time().abs_diff(Duration::from_millis(10)) < Duration::from_millis(1)
        );
    }

    #[test]
    fn reports_echo_the_last_sender_report() {
        let start = Instant::now();
        let mut reception = Reception::new(1, 48_000);
        assert_eq!(reception.report(start).last_sr, 0);
        let ntp = NtpTime(0x0000_1234_5678_0000);
        reception.sender_report(ntp, start);
        let report = reception.report(start + Duration::from_millis(500));
        assert_eq!(report.last_sr, 0x1234_5678);
        assert_eq!(report.delay_since_last_sr, 32768);
    }
}
