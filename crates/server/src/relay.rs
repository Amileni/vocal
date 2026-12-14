//! Voice relay: one task per session reads its datagrams and forwards them.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use quinn::Connection;
use tokio::sync::watch;
use tracing::info;
use vocal_protocol::{MAX_VOICE_PAYLOAD, decode_client_voice, encode_server_voice};

use crate::rate::RateWindow;
use crate::session::Shared;

/// Relay activity since the server started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelayCounters {
    /// Datagrams read from clients.
    pub received: u64,
    /// Datagrams that passed every check and were sent to the channel.
    pub relayed: u64,
    /// Datagrams dropped (rate, format, sender outside a channel or muted).
    pub dropped: u64,
}

/// Bound on the relay time samples kept between two log lines.
const MAX_SAMPLES: usize = 1 << 20;

pub(crate) struct RelayStats {
    counters: watch::Sender<RelayCounters>,
    /// Relay times in microseconds since the last log line.
    samples: Mutex<Vec<u32>>,
}

impl RelayStats {
    pub(crate) fn new() -> Self {
        Self {
            counters: watch::Sender::new(RelayCounters::default()),
            samples: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<RelayCounters> {
        self.counters.subscribe()
    }

    /// `Some(time)` for a relayed datagram, `None` for a dropped one.
    fn record(&self, relay_time: Option<Duration>) {
        if let Some(time) = relay_time {
            let micros = u32::try_from(time.as_micros()).unwrap_or(u32::MAX);
            let mut samples = self.samples.lock().unwrap_or_else(PoisonError::into_inner);
            if samples.len() < MAX_SAMPLES {
                samples.push(micros);
            }
        }
        self.counters.send_modify(|c| {
            c.received += 1;
            if relay_time.is_some() {
                c.relayed += 1;
            } else {
                c.dropped += 1;
            }
        });
    }

    fn take_samples(&self) -> Vec<u32> {
        std::mem::take(&mut *self.samples.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Reads the session's datagrams until the connection ends and relays them.
pub(crate) async fn run(conn: Connection, session: u32, shared: Arc<Shared>) {
    let mut rate = RateWindow::new();
    let mut targets = Vec::new();
    let mut out = Vec::with_capacity(12 + MAX_VOICE_PAYLOAD);
    while let Ok(datagram) = conn.read_datagram().await {
        let started = Instant::now();
        let relayed = relay_one(
            &datagram,
            session,
            &shared,
            started,
            &mut rate,
            &mut targets,
            &mut out,
        );
        shared
            .relay_stats
            .record(relayed.then(|| started.elapsed()));
    }
}

/// Checks one datagram and sends it to the other members of the channel.
fn relay_one(
    datagram: &[u8],
    session: u32,
    shared: &Shared,
    now: Instant,
    rate: &mut RateWindow,
    targets: &mut Vec<Connection>,
    out: &mut Vec<u8>,
) -> bool {
    if !rate.allow(now) {
        return false;
    }
    let Ok((header, payload)) = decode_client_voice(datagram) else {
        return false;
    };
    // The speaker id comes from the connection, never from the datagram.
    if encode_server_voice(header, session, payload, out).is_err() {
        return false;
    }
    if !shared.voice_targets(session, targets) {
        return false;
    }
    let datagram = Bytes::copy_from_slice(out);
    for target in targets.drain(..) {
        // Only fails if the peer disabled datagrams or the connection is gone; voice is never
        // queued or retransmitted.
        let _ = target.send_datagram(datagram.clone());
    }
    true
}

/// Logs the p50 and p99 relay times every `period`.
pub(crate) async fn log_relay_times(shared: Arc<Shared>, period: Duration) {
    let mut ticks = tokio::time::interval(period);
    ticks.tick().await;
    loop {
        ticks.tick().await;
        let mut samples = shared.relay_stats.take_samples();
        if let Some((p50, p99)) = summarize(&mut samples) {
            info!(
                packets = samples.len(),
                p50_us = p50,
                p99_us = p99,
                "voice relay time"
            );
        }
    }
}

/// p50 and p99 (nearest rank) of the samples, which get sorted.
fn summarize(samples: &mut [u32]) -> Option<(u32, u32)> {
    samples.sort_unstable();
    let percentile = |pct: usize| {
        let rank = (samples.len() * pct).div_ceil(100).max(1);
        samples.get(rank - 1).copied()
    };
    Some((percentile(50)?, percentile(99)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_nearest_rank() {
        let mut samples: Vec<u32> = (1..=100).collect();
        samples.reverse();
        assert_eq!(summarize(&mut samples), Some((50, 99)));
        assert_eq!(summarize(&mut [7]), Some((7, 7)));
        assert_eq!(summarize(&mut []), None);
    }
}
