//! Network impairments applied on receive, for tests.

use std::time::Duration;

/// Loss, reordering and jitter applied to received voice packets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LossSim {
    /// Same seed, same impairments.
    pub seed: u64,
    /// Probability that a packet is dropped, 0 to 1.
    pub loss: f64,
    /// Probability that a packet is held long enough to arrive after the next one, 0 to 1.
    pub reorder: f64,
    /// Extra delay, uniform between 0 and this.
    pub jitter_ms: u32,
}

/// A [`LossSim`] in progress.
pub(crate) struct Impairment {
    config: LossSim,
    state: u64,
}

impl Impairment {
    pub(crate) fn new(config: LossSim) -> Self {
        // splitmix64 of the seed: never 0, which xorshift cannot leave.
        let mut z = config.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self {
            config,
            state: (z ^ (z >> 31)) | 1,
        }
    }

    /// Uniform in `[0, 1)`.
    fn uniform(&mut self) -> f64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Extra delay of one packet of duration `frame`, or `None` if it is lost.
    pub(crate) fn delay(&mut self, frame: Duration) -> Option<Duration> {
        if self.uniform() < self.config.loss {
            return None;
        }
        let jitter =
            Duration::from_millis(u64::from(self.config.jitter_ms)).mul_f64(self.uniform());
        let reorder = if self.uniform() < self.config.reorder {
            frame.mul_f64(1.5)
        } else {
            Duration::ZERO
        };
        Some(jitter + reorder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(10);

    fn sim(loss: f64, reorder: f64, jitter_ms: u32) -> Impairment {
        Impairment::new(LossSim {
            seed: 42,
            loss,
            reorder,
            jitter_ms,
        })
    }

    #[test]
    fn loss_rate_matches() {
        let mut s = sim(0.1, 0.0, 0);
        let lost = (0..10_000).filter(|_| s.delay(FRAME).is_none()).count();
        assert!((900..=1100).contains(&lost), "{lost} lost of 10000");
    }

    #[test]
    fn delays_stay_in_bounds() {
        let mut s = sim(0.0, 0.0, 20);
        for _ in 0..10_000 {
            let d = s.delay(FRAME).unwrap();
            assert!(d <= Duration::from_millis(20), "{d:?}");
        }
        let mut s = sim(0.0, 1.0, 0);
        assert_eq!(s.delay(FRAME), Some(Duration::from_millis(15)));
    }

    #[test]
    fn same_seed_same_impairments() {
        let (mut a, mut b) = (sim(0.3, 0.1, 30), sim(0.3, 0.1, 30));
        for _ in 0..1000 {
            assert_eq!(a.delay(FRAME), b.delay(FRAME));
        }
        let mut zero = Impairment::new(LossSim {
            seed: 0,
            loss: 0.5,
            reorder: 0.0,
            jitter_ms: 0,
        });
        let lost = (0..1000).filter(|_| zero.delay(FRAME).is_none()).count();
        assert!(
            (400..=600).contains(&lost),
            "seed 0 must still be random: {lost}"
        );
    }
}
