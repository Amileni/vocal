//! Jitter buffer, one per sender (`docs/spec/04-audio.md`).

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

/// Reorders one sender's packets and paces their playout.
pub struct JitterBuffer {}

impl JitterBuffer {
    pub fn new(_frame_samples: u32) -> Self {
        Self {}
    }

    pub fn push(&mut self, _packet: VoicePacket, _arrival: Duration) {}

    pub fn pop(&mut self) -> Playout {
        Playout::Silence
    }

    pub fn target_ms(&self) -> u32 {
        0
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
