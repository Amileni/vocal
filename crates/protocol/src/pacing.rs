//! Pacing of file transfers (decision D9 of the phase 3 plan): one token bucket shared by
//! every download of the server, and one by every upload of a client, so transfers never fill
//! an upload link and delay voice.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

/// Bytes the bucket holds when full: a burst of a quarter of a second at most.
const MAX_BURST: f64 = 256.0 * 1024.0;

/// A token bucket in bytes per second. `take` reserves at once and waits for the bytes it
/// took beyond what the bucket held, so concurrent transfers share the rate in turn.
#[derive(Debug)]
pub struct Pacer {
    /// Bytes per second; 0 = no limit.
    rate: f64,
    capacity: f64,
    state: Mutex<Bucket>,
}

#[derive(Debug)]
struct Bucket {
    /// May go below zero: bytes already promised to waiting transfers.
    tokens: f64,
    last: Instant,
}

impl Pacer {
    pub fn new(bytes_per_second: u64) -> Self {
        // Precision loss only above 2^53 bytes per second.
        #[allow(clippy::cast_precision_loss)]
        let rate = bytes_per_second as f64;
        let capacity = MAX_BURST.min(rate / 4.0);
        Self {
            rate,
            capacity,
            state: Mutex::new(Bucket {
                tokens: capacity,
                last: Instant::now(),
            }),
        }
    }

    /// From a limit in MiB/s, 0 = no limit.
    pub fn mib_per_second(mib: u64) -> Self {
        Self::new(mib.saturating_mul(1024 * 1024))
    }

    /// Waits until `bytes` may be sent.
    pub async fn take(&self, bytes: usize) {
        if self.rate <= 0.0 {
            return;
        }
        let wait = {
            let mut bucket = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            let elapsed = now.duration_since(bucket.last).as_secs_f64();
            bucket.tokens = (bucket.tokens + elapsed * self.rate).min(self.capacity);
            bucket.last = now;
            #[allow(clippy::cast_precision_loss)]
            let wanted = bytes as f64;
            bucket.tokens -= wanted;
            if bucket.tokens >= 0.0 {
                return;
            }
            Duration::from_secs_f64(-bucket.tokens / self.rate)
        };
        tokio::time::sleep(wait).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1024 * 1024;
    const CHUNK: usize = 16 * 1024;

    async fn send(pacer: &Pacer, bytes: usize) {
        for _ in 0..bytes / CHUNK {
            pacer.take(CHUNK).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn four_mib_at_one_mib_per_second() {
        let pacer = Pacer::mib_per_second(1);
        let start = Instant::now();
        send(&pacer, 4 * MIB).await;
        let took = start.elapsed().as_secs_f64();
        // The first quarter second comes from the full bucket.
        assert!((3.7..3.8).contains(&took), "{took}");
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_transfers_share_the_rate() {
        let pacer = Pacer::mib_per_second(1);
        let start = Instant::now();
        tokio::join!(send(&pacer, 2 * MIB), send(&pacer, 2 * MIB));
        let took = start.elapsed().as_secs_f64();
        assert!((3.7..3.8).contains(&took), "{took}");
    }

    #[tokio::test(start_paused = true)]
    async fn zero_means_no_limit() {
        let pacer = Pacer::mib_per_second(0);
        let start = Instant::now();
        send(&pacer, 64 * MIB).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
    }
}
