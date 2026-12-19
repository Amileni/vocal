//! `vocal-cli bench`: relay measurements with simulated clients in one process.
//!
//! Every client joins the same channel; the speakers send one packet per 20 ms whose payload
//! starts with the send time, so each receiver measures the one-way time from a sender's
//! `send_voice` to its own event (client, network, server relay, network, client). All clients
//! share one clock, which makes this one-way time exact. `--bulk-mib` sends that much data to
//! the server's test sink on the first speaker's connection, so voice and the transfer share
//! the same QUIC connection, as a file upload will.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, ensure};
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};
use vocal_client_core::{Client, ClientEvent, ConnectOptions, VoiceSender};
use vocal_protocol::VoiceHeader;

/// One packet per 20 ms, as the `Voice` profile sends.
const FRAME: Duration = Duration::from_millis(20);
const FRAME_SAMPLES: u32 = 960;
/// About what Opus produces at 64 kbit/s for 20 ms.
const PAYLOAD_LEN: usize = 160;
/// Longest wait for packets still in flight once the speakers have stopped.
const DRAIN: Duration = Duration::from_secs(2);
const DRAIN_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone)]
pub struct BenchOptions {
    /// Used for every client; `display_name` gets `-1`, `-2`... appended.
    pub connect: ConnectOptions,
    pub clients: usize,
    pub speakers: usize,
    pub duration: Duration,
    pub channel: u64,
    /// Bytes sent to the test sink, starting at a quarter of the duration.
    pub bulk_bytes: Option<u64>,
}

/// Voice packets over a period.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VoiceStats {
    /// Packets sent by the speakers.
    pub sent: u64,
    /// Packets that should have been received: each sent packet, once per other client.
    pub expected: u64,
    pub received: u64,
    /// One-way time from sender to receiver.
    pub p50: Duration,
    pub p99: Duration,
    pub max: Duration,
}

impl VoiceStats {
    pub fn lost(&self) -> u64 {
        self.expected.saturating_sub(self.received)
    }

    fn lost_percent(&self) -> f64 {
        if self.expected == 0 {
            return 0.0;
        }
        self.lost() as f64 * 100.0 / self.expected as f64
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BulkStats {
    pub bytes: u64,
    pub elapsed: Duration,
    /// Voice packets sent while the transfer was running.
    pub voice: VoiceStats,
    /// The same, from the speaker whose connection carries the transfer only.
    pub transfer_speaker: VoiceStats,
    /// The same, from the other speakers only; `None` with a single speaker. If these are
    /// delayed too, the queue is in the shared link rather than in the transfer's connection.
    pub other_speakers: Option<VoiceStats>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BenchReport {
    pub clients: usize,
    pub speakers: usize,
    pub duration: Duration,
    pub voice: VoiceStats,
    pub bulk: Option<BulkStats>,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn write_voice(f: &mut fmt::Formatter<'_>, label: &str, v: &VoiceStats) -> fmt::Result {
    writeln!(
        f,
        "{label}: sent {}, expected {}, received {}, lost {} ({:.3} %)",
        v.sent,
        v.expected,
        v.received,
        v.lost(),
        v.lost_percent()
    )?;
    writeln!(
        f,
        "{label}: one-way p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms",
        ms(v.p50),
        ms(v.p99),
        ms(v.max)
    )
}

impl fmt::Display for BenchReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "clients {}, speakers {}, {:.1} s",
            self.clients,
            self.speakers,
            self.duration.as_secs_f64()
        )?;
        write_voice(f, "voice", &self.voice)?;
        if let Some(bulk) = &self.bulk {
            let mib = bulk.bytes as f64 / f64::from(1u32 << 20);
            writeln!(
                f,
                "transfer: {mib:.1} MiB to the sink in {:.2} s ({:.1} MiB/s)",
                bulk.elapsed.as_secs_f64(),
                mib / bulk.elapsed.as_secs_f64().max(1e-9)
            )?;
            write_voice(f, "voice during the transfer", &bulk.voice)?;
            write_voice(
                f,
                "  from the transfer's connection",
                &bulk.transfer_speaker,
            )?;
            if let Some(others) = &bulk.other_speakers {
                write_voice(f, "  from the other speakers", others)?;
            }
        }
        Ok(())
    }
}

/// Microseconds since `epoch`.
fn micros(epoch: Instant, at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(epoch).as_micros()).unwrap_or(u64::MAX)
}

/// Sends one packet per frame from `start` until `end`; returns the send times.
async fn speak(
    sender: VoiceSender,
    index: u8,
    epoch: Instant,
    start: Instant,
    end: Instant,
) -> Vec<u64> {
    let mut sent = Vec::new();
    let mut payload = [0u8; PAYLOAD_LEN];
    // Bytes 0..8: send time; byte 8: speaker index.
    payload[8] = index;
    let mut header = VoiceHeader {
        flags: 0,
        seq: 0,
        timestamp: 0,
    };
    // Absolute deadlines: a late wake-up (about 15.6 ms timer steps on Windows) is caught up
    // at once, so the rate stays 50 packets per second, as a sender paced by its device.
    let mut tick = tokio::time::interval_at(start, FRAME);
    tick.set_missed_tick_behavior(MissedTickBehavior::Burst);
    loop {
        if tick.tick().await >= end {
            return sent;
        }
        let now = micros(epoch, Instant::now());
        payload[..8].copy_from_slice(&now.to_be_bytes());
        if sender.send(header, &payload).is_ok() {
            sent.push(now);
        }
        header.seq = header.seq.wrapping_add(1);
        header.timestamp = header.timestamp.wrapping_add(FRAME_SAMPLES);
    }
}

/// Records `(speaker index, send time, one-way time)`, times in microseconds, for every voice packet received, until
/// the client closes.
async fn receive(
    mut events: mpsc::Receiver<ClientEvent>,
    epoch: Instant,
    count: Arc<AtomicU64>,
) -> Vec<(u8, u64, u64)> {
    let mut samples = Vec::new();
    while let Some(event) = events.recv().await {
        if let ClientEvent::Voice { payload, .. } = event {
            let now = micros(epoch, Instant::now());
            let Some(sent) = payload.first_chunk::<8>().map(|b| u64::from_be_bytes(*b)) else {
                continue;
            };
            let index = payload.get(8).copied().unwrap_or_default();
            samples.push((index, sent, now.saturating_sub(sent)));
            count.fetch_add(1, Ordering::Relaxed);
        }
    }
    samples
}

/// Nearest-rank percentile of sorted values.
fn percentile(sorted: &[u64], p: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let rank = (p * sorted.len() as f64).ceil() as usize;
    let index = rank.clamp(1, sorted.len()) - 1;
    Duration::from_micros(sorted.get(index).copied().unwrap_or_default())
}

/// Statistics of the packets sent in `[from, to]` (microseconds since the start).
fn voice_stats(
    sent: &[u64],
    samples: &[(u64, u64)],
    receivers: u64,
    from: u64,
    to: u64,
) -> VoiceStats {
    let in_window = |t: u64| (from..=to).contains(&t);
    let sent = sent.iter().filter(|&&t| in_window(t)).count() as u64;
    let mut times: Vec<u64> = samples
        .iter()
        .filter(|(t, _)| in_window(*t))
        .map(|&(_, d)| d)
        .collect();
    times.sort_unstable();
    VoiceStats {
        sent,
        expected: sent * receivers,
        received: times.len() as u64,
        p50: percentile(&times, 0.50),
        p99: percentile(&times, 0.99),
        max: Duration::from_micros(times.last().copied().unwrap_or_default()),
    }
}

pub async fn run(options: BenchOptions) -> anyhow::Result<BenchReport> {
    ensure!(options.clients >= 2, "--clients: at least 2");
    ensure!(
        (1..=options.clients).contains(&options.speakers),
        "--speakers: between 1 and the number of clients"
    );

    let mut clients = Vec::with_capacity(options.clients);
    let mut event_queues = Vec::with_capacity(options.clients);
    for i in 1..=options.clients {
        let mut connect = options.connect.clone();
        connect.display_name = format!("{}-{i}", options.connect.display_name);
        let (client, events) = Client::connect(connect)
            .await
            .with_context(|| format!("client {i} cannot connect"))?;
        // The server has added the client to the channel when the join is answered.
        client
            .join(options.channel)
            .await
            .with_context(|| format!("client {i} cannot join channel {}", options.channel))?;
        clients.push(client);
        event_queues.push(events);
    }

    let epoch = Instant::now();
    let end = epoch + options.duration;
    let count = Arc::new(AtomicU64::new(0));
    let receivers: Vec<_> = event_queues
        .into_iter()
        .map(|events| tokio::spawn(receive(events, epoch, count.clone())))
        .collect();
    let speakers: Vec<_> = clients
        .iter()
        .take(options.speakers)
        .enumerate()
        .map(|(k, client)| {
            // Spread the speakers over one frame.
            let offset = FRAME * u32::try_from(k).unwrap_or(0) / options.speakers as u32;
            let index = u8::try_from(k).unwrap_or(u8::MAX);
            tokio::spawn(speak(
                client.voice_sender(),
                index,
                epoch,
                epoch + offset,
                end,
            ))
        })
        .collect();

    let bulk = async {
        let (Some(bytes), Some(client)) = (options.bulk_bytes, clients.first()) else {
            return Ok(None);
        };
        tokio::time::sleep_until(epoch + options.duration / 4).await;
        let start = Instant::now();
        client.send_to_sink(bytes).await?;
        anyhow::Ok(Some((bytes, start, Instant::now())))
    };
    let (bulk, ()) = tokio::join!(bulk, tokio::time::sleep_until(end));
    let bulk = bulk.context("transfer to the sink failed")?;

    let mut sent_by = Vec::with_capacity(speakers.len());
    for speaker in speakers {
        sent_by.push(speaker.await?);
    }
    let sent: Vec<u64> = sent_by.concat();
    let receivers_per_packet = options.clients as u64 - 1;
    let expected = sent.len() as u64 * receivers_per_packet;
    let drain_end = Instant::now() + DRAIN;
    while count.load(Ordering::Relaxed) < expected && Instant::now() < drain_end {
        tokio::time::sleep(DRAIN_POLL).await;
    }
    for client in clients {
        client.close().await;
    }
    let mut tagged = Vec::new();
    for receiver in receivers {
        tagged.extend(receiver.await?);
    }
    let samples_of = |keep: &dyn Fn(u8) -> bool| -> Vec<(u64, u64)> {
        tagged
            .iter()
            .filter(|(i, _, _)| keep(*i))
            .map(|&(_, t, d)| (t, d))
            .collect()
    };
    let samples = samples_of(&|_| true);

    Ok(BenchReport {
        clients: options.clients,
        speakers: options.speakers,
        duration: options.duration,
        voice: voice_stats(&sent, &samples, receivers_per_packet, 0, u64::MAX),
        bulk: bulk.map(|(bytes, start, stop)| BulkStats {
            bytes,
            elapsed: stop - start,
            voice: voice_stats(
                &sent,
                &samples,
                receivers_per_packet,
                micros(epoch, start),
                micros(epoch, stop),
            ),
            transfer_speaker: voice_stats(
                sent_by.first().map_or(&[][..], Vec::as_slice),
                &samples_of(&|i| i == 0),
                receivers_per_packet,
                micros(epoch, start),
                micros(epoch, stop),
            ),
            other_speakers: (options.speakers > 1).then(|| {
                voice_stats(
                    &sent_by.get(1..).unwrap_or_default().concat(),
                    &samples_of(&|i| i != 0),
                    receivers_per_packet,
                    micros(epoch, start),
                    micros(epoch, stop),
                )
            }),
        }),
    })
}

#[cfg(test)]
mod tests {
    use vocal_client_core::ServerTrust;
    use vocal_server::{Config, ServerHandle, ServerOptions};

    use super::*;

    const DEV_KEY: &str = "bench-test-key";

    async fn server(dir: &std::path::Path) -> ServerHandle {
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            format!(
                "data_dir = \"data\"\nquic_listen = \"127.0.0.1:0\"\ndev_key = \"{DEV_KEY}\"\n"
            ),
        )
        .unwrap();
        vocal_server::start(Config::load(&path).unwrap(), ServerOptions::default())
            .await
            .unwrap()
    }

    fn options(server: &ServerHandle, seconds: f64, bulk_bytes: Option<u64>) -> BenchOptions {
        BenchOptions {
            connect: ConnectOptions {
                server: server.local_addr().to_string(),
                trust: ServerTrust::Fingerprint(server.cert_fingerprint()),
                dev_key: DEV_KEY.to_owned(),
                display_name: "bench".to_owned(),
            },
            clients: 10,
            speakers: 3,
            duration: Duration::from_secs_f64(seconds),
            channel: 1,
            bulk_bytes,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn bench_runs_locally() {
        let dir = tempfile::tempdir().unwrap();
        let server = server(dir.path()).await;
        let report = run(options(&server, 2.0, None)).await.unwrap();
        println!("{report}");
        // 3 speakers for 2 s at 50 packets per second, each heard by 9 clients.
        assert!(report.voice.sent >= 3 * 90, "{report}");
        assert_eq!(report.voice.expected, report.voice.sent * 9);
        assert_eq!(report.voice.lost(), 0, "{report}");
        assert!(report.voice.p50 <= report.voice.p99);
        assert!(report.bulk.is_none());
        server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn bench_measures_voice_during_a_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let server = server(dir.path()).await;
        let report = run(options(&server, 2.0, Some(4 << 20))).await.unwrap();
        println!("{report}");
        let bulk = report.bulk.clone().expect("transfer statistics");
        assert_eq!(bulk.bytes, 4 << 20);
        assert!(bulk.elapsed > Duration::ZERO);
        assert!(report.voice.received > 0, "{report:?}");
        // Split: the speaker on the transfer's connection and the two others.
        let others = bulk.other_speakers.clone().expect("other speakers");
        assert_eq!(bulk.transfer_speaker.sent + others.sent, bulk.voice.sent);
        assert_eq!(
            bulk.transfer_speaker.received + others.received,
            bulk.voice.received
        );
        server.shutdown().await;
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let values: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile(&values, 0.50), Duration::from_micros(50));
        assert_eq!(percentile(&values, 0.99), Duration::from_micros(99));
        assert_eq!(percentile(&[7], 0.99), Duration::from_micros(7));
        assert_eq!(percentile(&[], 0.5), Duration::ZERO);
    }

    #[test]
    fn stats_count_only_the_window() {
        let sent = [10, 20, 30];
        let samples = [(10, 100), (10, 200), (20, 300), (30, 400)];
        let all = voice_stats(&sent, &samples, 2, 0, u64::MAX);
        assert_eq!(
            (all.sent, all.expected, all.received, all.lost()),
            (3, 6, 4, 2)
        );
        let window = voice_stats(&sent, &samples, 2, 15, 25);
        assert_eq!((window.sent, window.expected, window.received), (1, 2, 1));
        assert_eq!(window.max, Duration::from_micros(300));
    }
}
