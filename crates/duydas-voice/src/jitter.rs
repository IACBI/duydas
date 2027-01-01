//! The jitter buffer: holds one source's packets until their turn to play, at a delay fitted to
//! how unevenly they arrive.
//!
//! Every packet holds one frame. The caller asks for a frame each time its audio device needs
//! one, and that is the packet's turn. A packet's *margin* is how long before its turn it
//! arrived; a late packet's is negative. The buffer keeps the last margins and looks at a low
//! quantile of them, set by [`Config::late`]:
//!
//! - below zero, too many packets come late: the delay grows by a frame, by concealing one more
//!   frame before the next packet plays. It grows too when three of the last eight are late,
//!   since a step in the network's delay would take long to reach the quantile;
//! - above a frame and a half, the delay shrinks by a frame where that is free: a frame no
//!   packet came for, as in a pause in sending (DTX);
//! - above two and a half frames for a second, a frame with a packet is dropped too, once a
//!   second, and faster the further above five frames it is.
//!
//! Recovering a lost frame from the next packet's redundancy needs that packet to be there at
//! the lost one's turn, a frame early. After a loss between two packets that came, the margins
//! above are a frame higher for a while.

use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// Margins kept: five seconds of 20 ms packets.
const WINDOW: usize = 250;
/// Margins needed before the delay changes.
const MIN_SAMPLES: usize = 10;
/// The newest margins looked at for a sudden rise in delay, and how many of them being late
/// grows the delay at once: rare spikes seldom come together, a step in the delay does.
const RECENT: usize = 8;
const RECENT_LATE: usize = 3;
/// With no packets for this long and none waiting, the source has stopped.
const IDLE: Duration = Duration::from_secs(1);
/// How long the delay must stay well above what is needed before frames with packets are
/// dropped to bring it down.
const HOLD: Duration = Duration::from_secs(1);
/// With more frames than this above what is needed, they are dropped faster, as after a stall.
const FAR: i64 = 4;
/// So many of them go in that time at most.
const MOST_DROPS: i64 = 10;
/// After a packet is lost between two that came, how long the buffer keeps a frame more of
/// margin, so that the next packet is there to recover a lost one from.
const LOSSY: Duration = Duration::from_secs(10);
/// Late packets in a row, a second of them, after which, with nothing else coming for a
/// second either, the source is taken to have gone back in time for good rather than to be
/// sending stale copies.
const LATE_RUN: u32 = 50;
/// How many frames after the run's newest a late packet may be and go on with it, and how
/// many frames' time a run may stall before another can start in its place.
const RUN_GAP: i64 = 10;
/// How many frames' time a run may pause, as late packets delivered in bursts do, and still
/// go on.
const RUN_STALL: i64 = 25;
/// How long after the buffer started a burst has it go on from the burst's end: what a network
/// kept while it delivered nothing comes all at once, and the first of it is the oldest.
const CATCH_UP: Duration = Duration::from_secs(1);
/// How many frames further ahead of its turn than the first packet waits is such a burst: some
/// networks always deliver a quarter of a second at once. Once it is one, fewer go on with it.
const BURST: i64 = 15;
const BURST_ON: i64 = 5;
/// The most a buffer holds, whatever its configuration asks.
const MAX_DELAY: Duration = Duration::from_secs(10);
/// The largest payload taken: an RTP packet in one Ethernet frame.
const MAX_PAYLOAD: usize = 1500;
/// Extended timestamps start here, so that one from before the first stays positive.
const ORIGIN: u64 = 1 << 32;

/// Settings for one source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Config {
    /// The RTP clock's rate.
    pub clock_rate: u32,
    /// Timestamp units in every packet's frame.
    pub frame: u32,
    /// The share of packets that may come too late for their turn before the delay grows: a
    /// late packet is concealed, which costs less than the delay that would wait for every
    /// rare spike.
    pub late: f64,
    /// The most the buffer holds, up to ten seconds; a packet further ahead starts it over.
    pub max_delay: Duration,
    /// How long the first packet waits, before the buffer knows the network; at most two
    /// frames short of `max_delay`.
    pub initial_delay: Duration,
}

impl Default for Config {
    /// Opus at 48 kHz in 20 ms frames.
    fn default() -> Self {
        Self {
            clock_rate: 48_000,
            frame: 960,
            // In the simulations (tests.rs), 1% held the delay above 250 ms for a network that
            // delays 2% of packets by 100 to 300 ms; 5% plays it at 67 ms, with 1.9% late.
            late: 0.05,
            max_delay: Duration::from_secs(1),
            // A frame and a half: with the wait for the device's next turn, the first margins
            // stay below where frames would be dropped.
            initial_delay: Duration::from_millis(30),
        }
    }
}

/// What to play for a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playout<'a> {
    /// The frame's packet.
    Frame(&'a [u8]),
    /// The frame's packet is missing, but the next one is here: decode the frame from the
    /// next one's redundancy, as Opus's in-band FEC carries, or conceal it if there is none.
    Recover(&'a [u8]),
    /// The frame's packet is missing, lost, late or not sent in a pause: conceal the frame.
    Conceal,
    /// The source is not playing: it has not started, or has stopped.
    Silence,
}

/// What the buffer has done, since it was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    /// Packets taken in.
    pub received: u64,
    /// Frames played from their packets.
    pub played: u64,
    /// Frames offered for recovery from the next packet.
    pub recovered: u64,
    /// Frames concealed, growing the delay included.
    pub concealed: u64,
    /// Packets that came after their turn.
    pub late: u64,
    pub duplicates: u64,
    /// Frames of delay added.
    pub grown: u64,
    /// Frames of delay taken away.
    pub shrunk: u64,
    /// Of those, frames whose packet was dropped.
    pub dropped: u64,
    /// Times the buffer started over: a packet too far ahead, or too far behind after a pause.
    pub restarts: u64,
}

#[derive(Debug, Clone)]
struct Slot {
    slot: i64,
    /// The packet's extended timestamp.
    extended: u64,
    full: bool,
    arrival: Instant,
    payload: Vec<u8>,
}

/// A turn that has passed: when, whether its packet played, and whether it came after.
#[derive(Debug, Clone, Copy)]
struct Turn {
    slot: i64,
    at: Instant,
    played: bool,
    heard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Empty,
    /// The first packet waits until then.
    Waiting(Instant),
    Playing,
}

/// One source's jitter buffer.
#[derive(Debug, Clone)]
pub struct JitterBuffer {
    config: Config,
    /// A frame's length, in microseconds.
    frame_us: i64,
    slots: Vec<Slot>,
    turns: Vec<Option<Turn>>,
    state: State,
    /// The extended timestamp of slot 0, and the highest seen.
    first: u64,
    last: Option<u64>,
    /// The slot whose turn comes next, and the highest slot holding a packet.
    next: i64,
    newest: i64,
    last_arrival: Option<Instant>,
    /// When the buffer last started to wait for the first packet's turn.
    started: Instant,
    /// Since then, a burst had it go on from a later packet.
    caught_up: bool,
    /// Margins in microseconds, less `shift` as it was when each was taken; the delay's
    /// changes since move them all.
    margins: Vec<i64>,
    cursor: usize,
    shift: i64,
    scratch: Vec<i64>,
    low: Option<i64>,
    stale: bool,
    /// The delay is well above what is needed, and from then on a frame with a packet may go.
    drops_at: Option<Instant>,
    /// Until when losses keep a frame more of margin.
    lossy_until: Option<Instant>,
    /// Late packets in a row, each newer than the one before, the newest of them, and when the
    /// run began.
    late_run: u32,
    late_last: Option<u64>,
    late_since: Option<Instant>,
    /// When the run last went on.
    late_at: Option<Instant>,
    /// The extended timestamp of the last frame played or dropped: nothing older plays.
    played_last: Option<u64>,
    /// A packet too far ahead, until the one after it confirms the jump: its extended
    /// timestamp, arrival and payload.
    jump: Option<(u64, Instant)>,
    jump_payload: Vec<u8>,
    stats: Stats,
}

impl JitterBuffer {
    /// A buffer for one source; its memory is allocated here.
    pub fn new(config: Config) -> Self {
        let max_delay = config.max_delay.min(MAX_DELAY);
        let frame = Duration::from_secs(u64::from(config.frame)) / config.clock_rate.max(1);
        let frame_us = (frame.as_micros() as i64).max(1);
        // At least four slots: a loss of two turns is told from what the turn before it held.
        let capacity = (max_delay.as_micros() as i64 / frame_us).max(3) as usize + 1;
        // The first packet plays before the packets behind it fill the ring and start it over,
        // with a frame to spare for the device's turn.
        let longest = Duration::from_micros(frame_us as u64 * (capacity as u64 - 3));
        let config = Config {
            max_delay,
            initial_delay: config.initial_delay.min(longest),
            ..config
        };
        let now = Instant::now();
        Self {
            config,
            frame_us,
            slots: vec![
                Slot {
                    slot: 0,
                    extended: 0,
                    full: false,
                    arrival: now,
                    payload: Vec::new(),
                };
                capacity
            ],
            turns: vec![None; capacity],
            state: State::Empty,
            first: 0,
            last: None,
            next: 0,
            newest: -1,
            last_arrival: None,
            started: now,
            caught_up: false,
            margins: Vec::with_capacity(WINDOW),
            cursor: 0,
            shift: 0,
            scratch: Vec::with_capacity(WINDOW),
            low: None,
            stale: false,
            drops_at: None,
            lossy_until: None,
            late_run: 0,
            late_last: None,
            late_since: None,
            late_at: None,
            played_last: None,
            jump: None,
            jump_payload: Vec::with_capacity(MAX_PAYLOAD),
            stats: Stats::default(),
        }
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// How much audio waits in the buffer, from the next turn to the newest packet.
    pub fn buffered(&self) -> Duration {
        let frames = (self.newest - self.next + 1).max(0) as u32;
        Duration::from_micros(self.frame_us as u64) * frames
    }

    /// Forgets the source, as when it starts its numbering over.
    pub fn reset(&mut self) {
        self.start_over();
        self.state = State::Empty;
        self.last = None;
        self.played_last = None;
        self.lossy_until = None;
        self.next = 0;
        self.newest = -1;
    }

    fn start_over(&mut self) {
        for slot in &mut self.slots {
            slot.full = false;
        }
        self.turns.fill(None);
        self.forget_margins();
        self.late_run = 0;
        self.late_last = None;
        self.late_since = None;
        self.late_at = None;
        self.jump = None;
    }

    fn forget_margins(&mut self) {
        self.margins.clear();
        self.cursor = 0;
        self.low = None;
        self.stale = false;
        self.drops_at = None;
    }

    fn index(&self, slot: i64) -> usize {
        slot.rem_euclid(self.slots.len() as i64) as usize
    }

    fn holds(&self, slot: i64) -> bool {
        let held = &self.slots[self.index(slot)];
        held.full && held.slot == slot
    }

    /// The timestamp extended past its wrap, from the highest seen.
    fn extend(&self, timestamp: u32) -> u64 {
        match self.last {
            None => ORIGIN + u64::from(timestamp),
            Some(last) => {
                let ahead = i64::from(timestamp.wrapping_sub(last as u32) as i32);
                (last as i64 + ahead) as u64
            }
        }
    }

    fn slot_of(&self, extended: u64) -> i64 {
        let frame = i64::from(self.config.frame.max(1));
        (extended as i64 - self.first as i64 + frame / 2).div_euclid(frame)
    }

    /// Plays from `slot` after the initial delay, as at the start.
    fn anchor(&mut self, slot: i64, now: Instant) {
        self.next = slot;
        self.newest = slot - 1;
        self.started = now;
        self.caught_up = false;
        self.state = State::Waiting(now + self.config.initial_delay);
    }

    /// Takes in a packet that arrived `now`: its RTP timestamp and payload.
    pub fn push(&mut self, timestamp: u32, payload: &[u8], now: Instant) {
        if payload.len() > MAX_PAYLOAD {
            return;
        }
        let extended = self.extend(timestamp);
        if self.state == State::Empty {
            self.first = extended;
            self.last = Some(extended);
            self.anchor(0, now);
            self.store(0, extended, payload, now);
            return;
        }
        let slot = self.slot_of(extended);
        let capacity = self.slots.len() as i64;
        let first_waits = self.config.initial_delay.as_micros() as i64 / self.frame_us;
        let burst = if self.caught_up { BURST_ON } else { BURST };
        // The first packet may be set to wait for longer than that.
        let has_just_started = matches!(self.state, State::Waiting(_))
            || now.saturating_duration_since(self.started) < CATCH_UP;
        if slot - self.next > (first_waits + burst).min(capacity - 2)
            && has_just_started
            && (1..=RUN_GAP).contains(&(slot - self.newest))
        {
            // The first packet came much later than this one, for when it was sent. So it says
            // nothing of the delay to keep, and the oldest go, as when the delay shrinks.
            let start = slot - first_waits.min(capacity - 2);
            for old in self.next..start {
                if self.holds(old) {
                    let index = self.index(old);
                    self.slots[index].full = false;
                    self.stats.dropped += 1;
                }
                self.stats.shrunk += 1;
            }
            self.next = start;
            self.caught_up = true;
            self.forget_margins();
        }
        if slot - self.next >= capacity - 1 {
            self.jumped(slot, extended, payload, now);
            return;
        }
        let newer = self.last.is_none_or(|last| extended > last);
        if newer {
            self.last = Some(extended);
        }
        if slot < self.next {
            let idle = self
                .last_arrival
                .is_none_or(|last| now.saturating_duration_since(last) >= IDLE);
            let remembered = self.turns[self.index(slot)]
                .is_some_and(|turn| turn.slot == slot && (turn.played || turn.heard));
            let resumed = idle
                && self.newest < self.next
                && !remembered
                && (newer || self.went_back(extended, now));
            if resumed {
                // The source resumed after a pause with its clock where it stopped, or went
                // back in time for good: what the buffer knew of the timing no longer holds.
                if !newer {
                    self.last = Some(extended);
                    self.played_last = None;
                }
                self.start_over();
                self.anchor(slot, now);
                self.stats.restarts += 1;
            } else if matches!(self.state, State::Waiting(_))
                && !self.caught_up
                && self.newest - slot < capacity - 1
                && self.played_last.is_none_or(|played| extended > played)
            {
                // Nothing has played since the start: a packet overtaken by the first is still
                // in time, unless it is a copy of one that played before, or the start was moved
                // past it.
                self.next = slot;
            } else {
                self.too_late(slot, extended, now);
                return;
            }
        }
        self.store(slot, extended, payload, now);
        self.admit_jump();
    }

    /// A packet too far ahead to hold: the source jumped, or the packet is a stray. As with a
    /// jump in sequence numbers (RFC 3550 A.1), the buffer starts over only once another
    /// packet comes as far from it as the time since, give or take a few frames: the next one,
    /// one it overtook, or the next after a pause in sending. A stray alone changes nothing.
    fn jumped(&mut self, slot: i64, extended: u64, payload: &[u8], now: Instant) {
        let elapsed = |arrival: Instant| {
            now.saturating_duration_since(arrival).as_micros() as i64 / self.frame_us
        };
        let in_step = |(candidate, arrival): (u64, Instant)| {
            let apart = slot - self.slot_of(candidate);
            apart != 0 && (apart - elapsed(arrival)).abs() <= RUN_GAP
        };
        let confirmed = self.jump.is_some_and(in_step);
        let Some((candidate, arrival)) = self.jump.take().filter(|_| confirmed) else {
            self.jump = Some((extended, now));
            self.jump_payload.clear();
            self.jump_payload.extend_from_slice(payload);
            return;
        };
        // Two that came together start the stream from the earlier. After a pause in sending
        // the held one is stale: playing from it would delay what comes now by the pause.
        let together = elapsed(arrival) <= RUN_GAP;
        let held_slot = self.slot_of(candidate);
        self.start_over();
        self.last = Some(extended.max(candidate));
        self.stats.restarts += 1;
        if together && (slot - held_slot).abs() < self.slots.len() as i64 - 1 {
            self.anchor(slot.min(held_slot), arrival);
            let held = std::mem::take(&mut self.jump_payload);
            self.store(held_slot, candidate, &held, arrival);
            self.jump_payload = held;
            self.store(slot, extended, payload, now);
        } else if slot > held_slot {
            // Stale, or too far apart to hold both: the stream goes on from the newer.
            self.anchor(slot, now);
            self.store(slot, extended, payload, now);
        } else {
            self.anchor(held_slot, arrival);
            let held = std::mem::take(&mut self.jump_payload);
            self.store(held_slot, candidate, &held, arrival);
            self.jump_payload = held;
        }
    }

    /// Takes in the packet held aside as too far ahead once the stream has passed its slot,
    /// a gap it fills; drops it once its turn has gone.
    fn admit_jump(&mut self) {
        let Some((candidate, arrival)) = self.jump else {
            return;
        };
        let slot = self.slot_of(candidate);
        if slot < self.next {
            self.jump = None;
        } else if slot <= self.newest {
            self.jump = None;
            let held = std::mem::take(&mut self.jump_payload);
            self.store(slot, candidate, &held, arrival);
            self.jump_payload = held;
        }
    }

    fn store(&mut self, slot: i64, extended: u64, payload: &[u8], now: Instant) {
        let index = self.index(slot);
        let held = &mut self.slots[index];
        if held.full && held.slot == slot {
            self.stats.duplicates += 1;
            return;
        }
        held.slot = slot;
        held.extended = extended;
        held.full = true;
        held.arrival = now;
        held.payload.clear();
        held.payload.extend_from_slice(payload);
        self.newest = self.newest.max(slot);
        self.last_arrival = Some(self.last_arrival.map_or(now, |last| last.max(now)));
        self.late_run = 0;
        self.late_last = None;
        self.late_since = None;
        self.late_at = None;
        self.stats.received += 1;
    }

    /// A packet whose turn has passed: a duplicate of one played or already late, or late.
    fn too_late(&mut self, slot: i64, extended: u64, now: Instant) {
        let index = self.index(slot);
        let missed = match self.turns[index].as_mut().filter(|turn| turn.slot == slot) {
            Some(turn) if turn.played || turn.heard => {
                self.stats.duplicates += 1;
                return;
            }
            Some(turn) => {
                // Copies of it that come later are duplicates, not more late packets.
                turn.heard = true;
                Some(turn.at)
            }
            None => None,
        };
        self.stats.late += 1;
        // A source that went back in time sends packets that move forward a frame or so at a
        // time: copies of one old packet, and strays, do not make a run, nor stop one.
        if self.goes_on(extended, now) {
            self.late_run = self.late_run.saturating_add(1);
            self.late_last = Some(extended);
            self.late_at = Some(now);
        } else if self.late_at.is_none_or(|at| self.stalled(at, now)) {
            self.late_run = 1;
            self.late_last = Some(extended);
            self.late_since = Some(now);
            self.late_at = Some(now);
        }
        // A packet later than the most the buffer can wait for says nothing of the delay to
        // keep: no delay would have played it.
        if let Some(at) = missed
            && let lateness = now.saturating_duration_since(at)
            && lateness <= self.config.max_delay
        {
            self.margin(-(lateness.as_micros() as i64));
        }
    }

    /// Whether late packets have come in a run that `extended` goes on, moving forward and at
    /// the pace of a source that sends: a burst of stale copies arrives at once.
    fn went_back(&self, extended: u64, now: Instant) -> bool {
        let span = self.frame_us * i64::from(LATE_RUN);
        self.late_run >= LATE_RUN
            && self.goes_on(extended, now)
            && self.late_since.is_some_and(|since| {
                now.saturating_duration_since(since).as_micros() as i64 >= span
            })
    }

    /// Whether a late packet goes on with the run: a frame to a few after its newest, and
    /// soon after that came.
    fn goes_on(&self, extended: u64, now: Instant) -> bool {
        let (Some(last), Some(at)) = (self.late_last, self.late_at) else {
            return false;
        };
        (1..=RUN_GAP).contains(&(self.slot_of(extended) - self.slot_of(last)))
            && !self.stalled(at, now)
    }

    /// Whether the run has not gone on for longer than a burst's pause since `at`.
    fn stalled(&self, at: Instant, now: Instant) -> bool {
        now.saturating_duration_since(at).as_micros() as i64 > self.frame_us * RUN_STALL
    }

    fn margin(&mut self, micros: i64) {
        let value = micros - self.shift;
        if self.margins.len() < WINDOW {
            self.margins.push(value);
        } else {
            self.margins[self.cursor] = value;
            self.cursor = (self.cursor + 1) % WINDOW;
        }
        self.stale = true;
    }

    /// How many of the newest margins are below `floor`.
    fn recent_late(&self, floor: i64) -> usize {
        let count = self.margins.len();
        let end = if count < WINDOW { count } else { self.cursor };
        (1..=RECENT.min(count))
            .filter(|back| self.margins[(end + count - back) % count] + self.shift < floor)
            .count()
    }

    /// The margin that only the share `late` of packets fall below.
    fn low_margin(&mut self) -> Option<i64> {
        if self.margins.len() < MIN_SAMPLES {
            return None;
        }
        if self.stale {
            self.scratch.clear();
            self.scratch.extend_from_slice(&self.margins);
            let rank = (self.config.late * self.scratch.len() as f64) as usize;
            let rank = rank.min(self.scratch.len() - 1);
            self.low = Some(*self.scratch.select_nth_unstable(rank).1);
            self.stale = false;
        }
        self.low.map(|low| low + self.shift)
    }

    /// The frame to play now, when the audio device needs one.
    pub fn pop(&mut self, now: Instant) -> Playout<'_> {
        match self.state {
            State::Empty => return Playout::Silence,
            State::Waiting(until) if now < until => return Playout::Silence,
            State::Waiting(_) => self.state = State::Playing,
            State::Playing => {}
        }
        let waiting = self.newest >= self.next;
        let idle = self
            .last_arrival
            .is_none_or(|last| now.saturating_duration_since(last) >= IDLE);
        if !waiting && idle {
            // The source stopped; time still passes for it, so that it resumes in step.
            self.next += 1;
            return Playout::Silence;
        }
        if self.adapt(now) {
            return Playout::Conceal;
        }
        let slot = self.next;
        self.next += 1;
        let index = self.index(slot);
        let present = self.holds(slot);
        self.turns[index] = Some(Turn {
            slot,
            at: now,
            played: present,
            heard: false,
        });
        if present {
            if self.after_loss(slot) {
                self.lossy_until = Some(now + LOSSY);
            }
            let arrival = self.slots[index].arrival;
            self.margin(now.saturating_duration_since(arrival).as_micros() as i64);
            self.played_last = Some(self.slots[index].extended);
            self.slots[index].full = false;
            self.stats.played += 1;
            return Playout::Frame(&self.slots[index].payload);
        }
        if self.holds(slot + 1) {
            self.stats.recovered += 1;
            return Playout::Recover(&self.slots[self.index(slot + 1)].payload);
        }
        self.stats.concealed += 1;
        Playout::Conceal
    }

    /// Whether one or two turns just before `slot` had no packet, after one that played: a
    /// loss. Pauses in sending are longer.
    fn after_loss(&self, slot: i64) -> bool {
        let played = |back: i64| {
            self.turns[self.index(slot - back)]
                .filter(|turn| turn.slot == slot - back)
                .map(|turn| turn.played)
        };
        played(1) == Some(false)
            && (played(2) == Some(true) || (played(2) == Some(false) && played(3) == Some(true)))
    }

    /// Changes the delay by a frame if the margins call for it; true when it grows, which
    /// conceals this turn's frame.
    fn adapt(&mut self, now: Instant) -> bool {
        let Some(low) = self.low_margin() else {
            return false;
        };
        let frame = self.frame_us;
        let hysteresis = frame / 2;
        let lossy = self.lossy_until.is_some_and(|until| now < until);
        let floor = if lossy { frame } else { 0 };
        let low = low - floor;
        let room = self.newest - self.next + 2 < self.slots.len() as i64;
        if (low < 0 || self.recent_late(floor) >= RECENT_LATE) && room {
            self.shift += frame;
            self.stats.grown += 1;
            self.stats.concealed += 1;
            self.drops_at = None;
            return true;
        }
        if low > 2 * frame + hysteresis {
            self.drops_at.get_or_insert(now + HOLD);
        } else {
            self.drops_at = None;
        }
        if low <= frame + hysteresis {
            return false;
        }
        let slot = self.next;
        let present = self.holds(slot);
        if !present && self.holds(slot + 1) {
            // A loss amid speech, not a pause: its frame can be recovered from the next packet.
            return false;
        }
        let held_long = self.drops_at.is_some_and(|at| at <= now);
        if present && !held_long {
            return false;
        }
        let index = self.index(slot);
        if present {
            self.played_last = Some(self.slots[index].extended);
            self.slots[index].full = false;
            self.stats.dropped += 1;
            let more = (low / frame - FAR).clamp(1, MOST_DROPS);
            self.drops_at = Some(now + HOLD / more as u32);
        }
        self.turns[index] = Some(Turn {
            slot,
            at: now,
            played: present,
            heard: false,
        });
        self.next += 1;
        self.shift -= frame;
        self.stats.shrunk += 1;
        false
    }
}
