//! Jitter buffer, one per sender (`docs/spec/04-audio.md`).

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

/// A received voice packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePacket {
    pub seq: u16,
    pub timestamp: u32,
    pub end_of_talk: bool,
    pub payload: Vec<u8>,
}

/// What to play for the next frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Playout {
    Packet(Vec<u8>),
    Fec(Vec<u8>),
    Conceal,
    Silence,
}

const SAMPLE_RATE: i64 = 48_000;
const INITIAL_TARGET_US: i64 = 20_000;
const MAX_DELAY_US: i64 = 120_000;
const MAX_CONCEAL_US: i64 = 100_000;
/// Arrival history used for the target, and the period of the depth adjustment.
const WINDOW_US: i64 = 2_000_000;
/// Samples needed before the target follows the measured jitter.
const MIN_SAMPLES: usize = 20;
/// Bound on the history, whatever the packet rate.
const MAX_SAMPLES: usize = 1000;
/// A sequence number this far from the stream starts a new stream (sender restarted).
const RESYNC_FRAMES: i64 = 1000;

#[derive(Debug)]
struct Stored {
    end_of_talk: bool,
    payload: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Nothing playing: waits until the target is buffered. `waited` counts pops since then.
    Idle {
        waited: i64,
    },
    Playing,
}

/// Reorders one sender's packets and paces their playout.
///
/// [`pop`](Self::pop) is called once per frame by the playout clock. Sequence numbers decide
/// the order; arrival times only feed the jitter estimate. The depth (frames buffered ahead of
/// playout) is compared with the target every 2 s: one frame is dropped when there was always
/// more than needed, one concealed frame is inserted when there was less. This keeps the delay
/// stable when the sender's clock runs slightly faster or slower.
#[derive(Debug)]
pub struct JitterBuffer {
    frame_us: i64,
    max_frames: i64,
    max_conceal: u32,
    window_pops: u32,

    packets: BTreeMap<i64, Stored>,
    /// Last sequence number and timestamp seen, with their unwrapped values.
    seq_ref: Option<(u16, i64)>,
    ts_ref: Option<(u32, i64)>,
    /// Next sequence number to play; earlier packets are late.
    next: Option<i64>,
    state: State,
    concealed: u32,
    spurt_ended: bool,

    /// Smallest depth seen during the current window, and pops counted in it.
    low_water: i64,
    window_count: u32,

    /// `(arrival, transit)` in µs, over the last 2 s of arrivals.
    samples: VecDeque<(i64, i64)>,
    scratch: Vec<i64>,
    target_us: i64,
}

impl JitterBuffer {
    /// A buffer for frames of `frame_samples` samples per channel at 48 kHz.
    pub fn new(frame_samples: u32) -> Self {
        let frame_us = (i64::from(frame_samples.max(1)) * 1_000_000 / SAMPLE_RATE).max(1);
        Self {
            frame_us,
            max_frames: (MAX_DELAY_US / frame_us).max(1),
            max_conceal: u32::try_from((MAX_CONCEAL_US / frame_us).max(1)).unwrap_or(u32::MAX),
            window_pops: u32::try_from((WINDOW_US / frame_us).max(1)).unwrap_or(u32::MAX),
            packets: BTreeMap::new(),
            seq_ref: None,
            ts_ref: None,
            next: None,
            state: State::Idle { waited: 0 },
            concealed: 0,
            spurt_ended: false,
            low_water: i64::MAX,
            window_count: 0,
            samples: VecDeque::new(),
            scratch: Vec::new(),
            target_us: INITIAL_TARGET_US.clamp(frame_us, MAX_DELAY_US.max(frame_us)),
        }
    }

    /// Current target delay, rounded up to the millisecond.
    pub fn target_ms(&self) -> u32 {
        u32::try_from((self.target_us + 999) / 1000).unwrap_or(u32::MAX)
    }

    fn target_frames(&self) -> i64 {
        ((self.target_us + self.frame_us - 1) / self.frame_us).max(1)
    }

    /// Adds a received packet; `arrival` is the receiver's monotonic time.
    pub fn push(&mut self, packet: VoicePacket, arrival: Duration) {
        let mut seq = self.unwrap_seq(packet.seq);
        if self
            .seq_ref
            .is_some_and(|(_, last)| (seq - last).abs() > RESYNC_FRAMES)
        {
            self.reset();
            seq = self.unwrap_seq(packet.seq);
        }
        // The reference follows the newest packet only, so late packets cannot shift it.
        if self.seq_ref.is_none_or(|(_, last)| seq > last) {
            self.seq_ref = Some((packet.seq, seq));
        }
        if self.next.is_some_and(|next| seq < next) || self.packets.contains_key(&seq) {
            return;
        }
        if self.spurt_ended {
            // A new talk spurt: the previous one says nothing about the sender's timestamps.
            self.samples.clear();
            self.spurt_ended = false;
        }

        let ts = self.unwrap_ts(packet.timestamp);
        let arrival_us = i64::try_from(arrival.as_micros()).unwrap_or(i64::MAX);
        self.record(arrival_us, arrival_us - ts * 1_000_000 / SAMPLE_RATE);

        self.packets.insert(
            seq,
            Stored {
                end_of_talk: packet.end_of_talk,
                payload: packet.payload,
            },
        );
        self.enforce_maximum();
    }

    fn unwrap_seq(&self, seq: u16) -> i64 {
        match self.seq_ref {
            Some((last, ext)) => ext + i64::from(seq.wrapping_sub(last) as i16),
            None => i64::from(seq),
        }
    }

    fn unwrap_ts(&mut self, ts: u32) -> i64 {
        let ext = match self.ts_ref {
            Some((last, ext)) => ext + i64::from(ts.wrapping_sub(last) as i32),
            None => i64::from(ts),
        };
        if self.ts_ref.is_none_or(|(_, last)| ext >= last) {
            self.ts_ref = Some((ts, ext));
        }
        ext
    }

    /// Forgets the stream: the next packet starts a new one.
    fn reset(&mut self) {
        self.packets.clear();
        self.seq_ref = None;
        self.ts_ref = None;
        self.next = None;
        self.state = State::Idle { waited: 0 };
        self.concealed = 0;
        self.samples.clear();
    }

    /// Records a transit time and updates the target: 95th percentile of the jitter over the
    /// last 2 s, plus one frame.
    fn record(&mut self, arrival_us: i64, transit_us: i64) {
        while self
            .samples
            .front()
            .is_some_and(|&(a, _)| a < arrival_us - WINDOW_US)
            || self.samples.len() >= MAX_SAMPLES
        {
            self.samples.pop_front();
        }
        self.samples.push_back((arrival_us, transit_us));
        if self.samples.len() < MIN_SAMPLES {
            return;
        }
        let min = self.samples.iter().map(|&(_, t)| t).min().unwrap_or(0);
        self.scratch.clear();
        self.scratch
            .extend(self.samples.iter().map(|&(_, t)| t - min));
        self.scratch.sort_unstable();
        let rank = (self.scratch.len() * 95).div_ceil(100).saturating_sub(1);
        let p95 = self.scratch.get(rank).copied().unwrap_or(0);
        self.target_us =
            (p95 + self.frame_us).clamp(self.frame_us, MAX_DELAY_US.max(self.frame_us));
    }

    /// Above 120 ms buffered ahead of playout, the oldest frames are dropped.
    fn enforce_maximum(&mut self) {
        // While idle, playout will start from the oldest buffered packet.
        let start = match self.state {
            State::Playing => self.next,
            State::Idle { .. } => self.packets.keys().next().copied(),
        };
        let (Some(start), Some(&newest)) = (start, self.packets.keys().next_back()) else {
            return;
        };
        if newest - start < self.max_frames {
            return;
        }
        let keep_from = newest - self.max_frames + 1;
        self.packets = self.packets.split_off(&keep_from);
        if self.state == State::Playing {
            self.next = Some(keep_from);
        }
    }

    /// Frames from the next one to play to the newest received, holes included.
    fn depth(&self, next: i64) -> i64 {
        self.packets
            .keys()
            .next_back()
            .map_or(0, |&newest| (newest - next + 1).max(0))
    }

    /// What to play for the next frame.
    pub fn pop(&mut self) -> Playout {
        if let State::Idle { waited } = self.state {
            let Some(&first) = self.packets.keys().next() else {
                self.state = State::Idle { waited: 0 };
                return Playout::Silence;
            };
            let target = self.target_frames();
            let end_buffered = self.packets.values().any(|p| p.end_of_talk);
            if self.depth(first) < target && waited < target && !end_buffered {
                self.state = State::Idle { waited: waited + 1 };
                return Playout::Silence;
            }
            self.state = State::Playing;
            self.next = Some(first);
            self.concealed = 0;
            self.low_water = i64::MAX;
            self.window_count = 0;
        }
        self.play()
    }

    fn play(&mut self) -> Playout {
        let Some(mut next) = self.next else {
            self.state = State::Idle { waited: 0 };
            return Playout::Silence;
        };

        let depth = self.depth(next);
        self.low_water = self.low_water.min(depth);
        self.window_count += 1;
        if self.window_count >= self.window_pops {
            let low_water = self.low_water;
            self.low_water = i64::MAX;
            self.window_count = 0;
            let target = self.target_frames();
            if low_water > target {
                // Always more than needed: drop one frame.
                self.packets.remove(&next);
                next += 1;
                self.next = Some(next);
            } else if low_water < target && depth > 0 && self.concealed < self.max_conceal {
                // Always less than needed: play one concealed frame and keep the packets.
                self.concealed += 1;
                return Playout::Conceal;
            }
        }

        if let Some(packet) = self.packets.remove(&next) {
            self.next = Some(next + 1);
            self.concealed = 0;
            if packet.end_of_talk {
                self.state = State::Idle { waited: 0 };
                self.spurt_ended = true;
            }
            return Playout::Packet(packet.payload);
        }

        if self.packets.range(next..).next().is_none() {
            // Nothing after it: probably late. Conceal without moving on, then give up.
            if self.concealed < self.max_conceal {
                self.concealed += 1;
                return Playout::Conceal;
            }
            self.state = State::Idle { waited: 0 };
            return Playout::Silence;
        }

        // Later packets are here: this frame is lost. Recover it from the next one's FEC.
        next += 1;
        self.next = Some(next);
        if let Some(following) = self.packets.get(&next) {
            return Playout::Fec(following.payload.clone());
        }
        if self.concealed < self.max_conceal {
            self.concealed += 1;
            return Playout::Conceal;
        }
        Playout::Silence
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 ms frames.
    const F: u32 = 480;
    const F_US: u64 = 10_000;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    fn packet(seq: u16, end_of_talk: bool) -> VoicePacket {
        VoicePacket {
            seq,
            timestamp: u32::from(seq).wrapping_mul(F),
            end_of_talk,
            payload: seq.to_be_bytes().to_vec(),
        }
    }

    fn played(seq: u16) -> Playout {
        Playout::Packet(seq.to_be_bytes().to_vec())
    }

    /// Pops through the start-up silence; returns the first audio frame.
    fn pop_until_audio(jb: &mut JitterBuffer) -> Playout {
        for _ in 0..100 {
            let out = jb.pop();
            if out != Playout::Silence {
                return out;
            }
        }
        panic!("playout never started");
    }

    #[test]
    fn reorders_packets() {
        let mut jb = JitterBuffer::new(F);
        jb.push(packet(0, false), ms(0));
        jb.push(packet(2, false), ms(20));
        jb.push(packet(1, false), ms(21));
        assert_eq!(pop_until_audio(&mut jb), played(0));
        assert_eq!(jb.pop(), played(1));
        assert_eq!(jb.pop(), played(2));
    }

    #[test]
    fn ignores_duplicates_and_late_packets() {
        let mut jb = JitterBuffer::new(F);
        for seq in 0..3 {
            jb.push(packet(seq, false), ms(u64::from(seq) * 10));
        }
        assert_eq!(pop_until_audio(&mut jb), played(0));
        assert_eq!(jb.pop(), played(1));
        // Late: already played.
        jb.push(packet(0, false), ms(30));
        jb.push(packet(1, false), ms(30));
        // Duplicate: the first copy is kept.
        let mut duplicate = packet(2, false);
        duplicate.payload = vec![0xEE];
        jb.push(duplicate, ms(30));
        assert_eq!(jb.pop(), played(2));
        assert_eq!(jb.pop(), Playout::Conceal);
    }

    #[test]
    fn gap_uses_next_packet_fec() {
        let mut jb = JitterBuffer::new(F);
        for seq in [0, 1, 3, 4] {
            jb.push(packet(seq, false), ms(u64::from(seq) * 10));
        }
        assert_eq!(pop_until_audio(&mut jb), played(0));
        assert_eq!(jb.pop(), played(1));
        assert_eq!(jb.pop(), Playout::Fec(3u16.to_be_bytes().to_vec()));
        assert_eq!(jb.pop(), played(3));
        assert_eq!(jb.pop(), played(4));
        // No next packet: concealment for 100 ms (10 frames), then silence.
        for _ in 0..10 {
            assert_eq!(jb.pop(), Playout::Conceal);
        }
        for _ in 0..20 {
            assert_eq!(jb.pop(), Playout::Silence);
        }
    }

    #[test]
    fn gap_without_next_packet_conceals() {
        let mut jb = JitterBuffer::new(F);
        for seq in [0, 1, 4] {
            jb.push(packet(seq, false), ms(u64::from(seq) * 10));
        }
        assert_eq!(pop_until_audio(&mut jb), played(0));
        assert_eq!(jb.pop(), played(1));
        assert_eq!(jb.pop(), Playout::Conceal); // 2: lost, 3 missing too
        assert_eq!(jb.pop(), Playout::Fec(4u16.to_be_bytes().to_vec())); // 3, from 4
        assert_eq!(jb.pop(), played(4));
    }

    #[test]
    fn long_gap_is_silence_after_100_ms() {
        let mut jb = JitterBuffer::new(F);
        jb.push(packet(0, false), ms(0));
        jb.push(packet(1, false), ms(10));
        assert_eq!(pop_until_audio(&mut jb), played(0));
        assert_eq!(jb.pop(), played(1));
        let gap: Vec<_> = (0..28).map(|_| jb.pop()).collect();
        assert!(gap[..10].iter().all(|p| *p == Playout::Conceal), "{gap:?}");
        assert!(gap[10..].iter().all(|p| *p == Playout::Silence), "{gap:?}");
        // The stream comes back: buffered again, then played.
        jb.push(packet(30, false), ms(300));
        jb.push(packet(31, false), ms(310));
        assert_eq!(pop_until_audio(&mut jb), played(30));
        assert_eq!(jb.pop(), played(31));
    }

    #[test]
    fn end_of_talk_gives_silence() {
        let mut jb = JitterBuffer::new(F);
        for seq in 0..5 {
            jb.push(packet(seq, seq == 4), ms(u64::from(seq) * 10));
        }
        assert_eq!(pop_until_audio(&mut jb), played(0));
        for seq in 1..5 {
            assert_eq!(jb.pop(), played(seq));
        }
        for _ in 0..30 {
            assert_eq!(jb.pop(), Playout::Silence);
        }
        // The next talk spurt plays normally.
        for seq in 5..10 {
            jb.push(packet(seq, false), ms(1000 + u64::from(seq) * 10));
        }
        assert_eq!(pop_until_audio(&mut jb), played(5));
        assert_eq!(jb.pop(), played(6));
    }

    #[test]
    fn short_talk_spurt_plays_at_once() {
        let mut jb = JitterBuffer::new(F);
        jb.push(packet(0, true), ms(0));
        assert_eq!(jb.pop(), played(0));
        assert_eq!(jb.pop(), Playout::Silence);
    }

    #[test]
    fn seq_and_timestamp_wrap() {
        let mut jb = JitterBuffer::new(F);
        let first_seq = u16::MAX - 9;
        let first_ts = u32::MAX - 4 * F;
        let mut heard = Vec::new();
        for i in 0..60u16 {
            let seq = first_seq.wrapping_add(i);
            jb.push(
                VoicePacket {
                    seq,
                    timestamp: first_ts.wrapping_add(u32::from(i) * F),
                    end_of_talk: false,
                    payload: seq.to_be_bytes().to_vec(),
                },
                ms(u64::from(i) * 10),
            );
            if let Playout::Packet(p) = jb.pop() {
                heard.push(u16::from_be_bytes([p[0], p[1]]));
            }
        }
        assert!(heard.len() >= 55, "{heard:?}");
        assert_eq!(heard[0], first_seq);
        assert!(
            heard.windows(2).all(|w| w[1] == w[0].wrapping_add(1)),
            "{heard:?}"
        );
        assert!(jb.target_ms() <= 20, "target {} ms", jb.target_ms());
    }

    #[test]
    fn initial_target_is_20_ms() {
        assert_eq!(JitterBuffer::new(F).target_ms(), 20);
        // Never below one frame.
        assert_eq!(JitterBuffer::new(1440).target_ms(), 30);
    }

    #[test]
    fn buffer_above_maximum_drops_oldest() {
        let mut jb = JitterBuffer::new(F);
        // 30 frames at once: only the newest 120 ms (12 frames) are kept.
        for seq in 0..30 {
            jb.push(packet(seq, false), ms(0));
        }
        assert_eq!(pop_until_audio(&mut jb), played(18));
    }

    #[test]
    fn sender_restart_resyncs() {
        let mut jb = JitterBuffer::new(F);
        for seq in 40_000..40_005 {
            jb.push(packet(seq, true), ms(u64::from(seq - 40_000) * 10));
        }
        while jb.pop() != Playout::Silence {}
        // New sequence numbers far behind: a new stream, not late packets.
        jb.push(packet(3, true), ms(5000));
        assert_eq!(jb.pop(), played(3));
    }

    /// Small deterministic generator for the simulations.
    struct XorShift(u64);

    impl XorShift {
        /// Uniform in `[-1, 1]`.
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        }
    }

    fn sim_packet(n: usize) -> VoicePacket {
        VoicePacket {
            seq: n as u16,
            timestamp: (n as u32).wrapping_mul(F),
            end_of_talk: false,
            payload: (n as u32).to_be_bytes().to_vec(),
        }
    }

    /// Plays `arrivals` (µs, indexed by packet number) with one pop every 10 ms and calls
    /// `on_pop(now_us, playout, buffer)` after each pop.
    fn simulate(
        jb: &mut JitterBuffer,
        arrivals: &[u64],
        mut on_pop: impl FnMut(u64, &Playout, &JitterBuffer),
    ) {
        let mut order: Vec<usize> = (0..arrivals.len()).collect();
        order.sort_by_key(|&n| arrivals[n]);
        let end = arrivals.iter().max().copied().unwrap_or(0) + 200_000;
        let mut i = 0;
        let mut now = 0;
        while now <= end {
            while let Some(&n) = order.get(i)
                && arrivals[n] <= now
            {
                jb.push(sim_packet(n), Duration::from_micros(arrivals[n]));
                i += 1;
            }
            let out = jb.pop();
            on_pop(now, &out, jb);
            now += F_US;
        }
    }

    #[test]
    fn target_grows_with_jitter() {
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        // 5 s steady, then 15 s with ±40 ms of jitter.
        let arrivals: Vec<u64> = (0..2000u64)
            .map(|n| {
                let jitter = if n >= 500 { rng.next() * 40_000.0 } else { 0.0 };
                (n * F_US + 50_000).saturating_add_signed(jitter as i64)
            })
            .collect();
        let mut jb = JitterBuffer::new(F);
        let mut steady = None;
        let mut peak = 0;
        simulate(&mut jb, &arrivals, |now, _, jb| {
            let target = jb.target_ms();
            assert!(target <= 120, "target {target} ms above the maximum");
            if now == 5_000_000 {
                steady = Some(target);
            }
            peak = peak.max(target);
        });
        let steady = steady.unwrap();
        assert!(steady <= 20, "steady target {steady} ms");
        assert!(
            peak >= 70,
            "target with ±40 ms jitter only reached {peak} ms"
        );
        assert!(jb.target_ms() >= 70, "final target {} ms", jb.target_ms());
    }

    #[test]
    fn clock_drift_does_not_accumulate() {
        // 10 minutes 0.1 % faster, then 10 minutes 0.1 % slower, 30 ms network delay.
        let frames = 60_000;
        let mut arrivals = Vec::with_capacity(2 * frames);
        let mut sent = 0.0f64;
        for n in 0..2 * frames {
            arrivals.push(sent as u64 + 30_000);
            sent += if n < frames { 9_990.0 } else { 10_010.0 };
        }
        let mut jb = JitterBuffer::new(F);
        let mut heard = 0usize;
        let mut other = 0usize;
        simulate(&mut jb, &arrivals, |now, out, jb| match out {
            Playout::Packet(p) => {
                heard += 1;
                let n = u32::from_be_bytes([p[0], p[1], p[2], p[3]]) as usize;
                let delay = now as i64 - arrivals[n] as i64;
                let bound = (i64::from(jb.target_ms()) + 2 * 10) * 1000;
                assert!(
                    delay <= bound,
                    "packet {n}: delay {delay} µs, bound {bound} µs"
                );
            }
            Playout::Silence if heard == 0 || heard >= arrivals.len() - 200 => {}
            _ => other += 1,
        });
        assert!(
            heard >= arrivals.len() * 99 / 100,
            "only {heard} packets played"
        );
        assert!(
            other <= arrivals.len() / 200,
            "{other} frames concealed or skipped"
        );
    }
}
