//! `vocal-cli bench`: relay measurements with simulated clients in one process.
//!
//! Every client joins the same channel; the speakers send one packet per 20 ms whose payload
//! starts with the send time, so each receiver measures the one-way time from a sender's
//! `send_voice` to its own event (client, network, server relay, network, client). All clients
//! share one clock, which makes this one-way time exact. All clients log in with the same
//! account: the first one with the given credentials, the others with the session token it
//! received.
//!
//! With an upload, the last client sends that many random bytes as one file into the channel
//! from a quarter of the run on, paced like the application (decision D9), and the voice
//! packets sent while it lasts are counted apart.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, ensure};
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};
use vocal_client_core::{Client, ClientEvent, ConnectOptions, Credentials, Pacer, VoiceSender};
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
    /// Used by the first client; the others use the token it receives after a password login.
    pub connect: ConnectOptions,
    pub clients: usize,
    pub speakers: usize,
    pub duration: Duration,
    pub channel: u64,
    pub upload: Option<UploadOptions>,
}

/// A file uploaded by the last client during the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadOptions {
    pub bytes: usize,
    /// Upload limit in MiB/s; 0 = none.
    pub pace_mib_per_s: u64,
}

/// What the upload took and the voice packets sent during it and outside it.
#[derive(Debug, Clone, PartialEq)]
pub struct UploadReport {
    pub bytes: usize,
    pub pace_mib_per_s: u64,
    pub started: Duration,
    pub took: Duration,
    pub during: VoiceStats,
    pub quiet: VoiceStats,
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
pub struct BenchReport {
    pub clients: usize,
    pub speakers: usize,
    pub duration: Duration,
    pub voice: VoiceStats,
    pub upload: Option<UploadReport>,
    /// Session token received by the first client after a password login.
    pub issued_token: Option<Vec<u8>>,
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
        if let Some(upload) = &self.upload {
            let pace = match upload.pace_mib_per_s {
                0 => "no limit".to_owned(),
                mib => format!("limit {mib} MiB/s"),
            };
            let secs = upload.took.as_secs_f64();
            let rate = if secs > 0.0 {
                upload.bytes as f64 / (1024.0 * 1024.0) / secs
            } else {
                0.0
            };
            writeln!(
                f,
                "upload: {:.1} MiB ({pace}) from {:.1} s, took {:.2} s ({rate:.2} MiB/s)",
                upload.bytes as f64 / (1024.0 * 1024.0),
                upload.started.as_secs_f64(),
                secs
            )?;
            write_voice(f, "voice during upload", &upload.during)?;
            write_voice(f, "voice outside upload", &upload.quiet)?;
        }
        Ok(())
    }
}

/// Bytes without visible structure, standing in for an encrypted file (xorshift64).
fn noise(len: usize) -> Vec<u8> {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut bytes = Vec::with_capacity(len + 8);
    while bytes.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bytes.extend_from_slice(&state.to_le_bytes());
    }
    bytes.truncate(len);
    bytes
}

/// Microseconds since `epoch`.
fn micros(epoch: Instant, at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(epoch).as_micros()).unwrap_or(u64::MAX)
}

/// Sends one packet per frame from `start` until `end`; returns the send times.
async fn speak(sender: VoiceSender, epoch: Instant, start: Instant, end: Instant) -> Vec<u64> {
    let mut sent = Vec::new();
    // Bytes 0..8: send time.
    let mut payload = [0u8; PAYLOAD_LEN];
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

/// Records `(send time, one-way time)`, in microseconds, for every voice packet received,
/// until the client closes.
async fn receive(
    mut events: mpsc::Receiver<ClientEvent>,
    epoch: Instant,
    count: Arc<AtomicU64>,
) -> Vec<(u64, u64)> {
    let mut samples = Vec::new();
    while let Some(event) = events.recv().await {
        if let ClientEvent::Voice { payload, .. } = event {
            let now = micros(epoch, Instant::now());
            let Some(sent) = payload.first_chunk::<8>().map(|b| u64::from_be_bytes(*b)) else {
                continue;
            };
            samples.push((sent, now.saturating_sub(sent)));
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
    let mut connect = options.connect.clone();
    let mut issued_token = None;
    for i in 1..=options.clients {
        let (client, mut events) = Client::connect(connect.clone())
            .await
            .with_context(|| format!("client {i} cannot connect"))?;
        if matches!(connect.credentials, Credentials::Password { .. }) {
            // `State` comes first, then the token.
            let token = loop {
                match events.recv().await {
                    Some(ClientEvent::TokenIssued(token)) => break token,
                    Some(_) => {}
                    None => anyhow::bail!("client {i} lost its connection"),
                }
            };
            connect.credentials = Credentials::Token(token.clone());
            issued_token = Some(token);
        }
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
            tokio::spawn(speak(client.voice_sender(), epoch, epoch + offset, end))
        })
        .collect();

    let uploader = match (options.upload, clients.last()) {
        (Some(upload), Some(client)) => {
            let blob = noise(upload.bytes);
            let pacer = Pacer::mib_per_second(upload.pace_mib_per_s);
            let start = epoch + options.duration / 4;
            tokio::time::sleep_until(start).await;
            let file = client.upload_blob(options.channel, &blob, &pacer).await;
            let done = Instant::now();
            file.context("the upload failed")?;
            Some((upload, micros(epoch, start), micros(epoch, done)))
        }
        _ => None,
    };

    tokio::time::sleep_until(end).await;

    let mut sent = Vec::new();
    for speaker in speakers {
        sent.extend(speaker.await?);
    }
    let receivers_per_packet = options.clients as u64 - 1;
    let expected = sent.len() as u64 * receivers_per_packet;
    let drain_end = Instant::now() + DRAIN;
    while count.load(Ordering::Relaxed) < expected && Instant::now() < drain_end {
        tokio::time::sleep(DRAIN_POLL).await;
    }
    for client in clients {
        client.close().await;
    }
    let mut samples = Vec::new();
    for receiver in receivers {
        samples.extend(receiver.await?);
    }

    let upload = uploader.map(|(upload, from, to)| {
        let during = voice_stats(&sent, &samples, receivers_per_packet, from, to);
        let outside: Vec<u64> = sent
            .iter()
            .copied()
            .filter(|t| !(from..=to).contains(t))
            .collect();
        let outside_samples: Vec<(u64, u64)> = samples
            .iter()
            .copied()
            .filter(|(t, _)| !(from..=to).contains(t))
            .collect();
        UploadReport {
            bytes: upload.bytes,
            pace_mib_per_s: upload.pace_mib_per_s,
            started: Duration::from_micros(from),
            took: Duration::from_micros(to.saturating_sub(from)),
            during,
            quiet: voice_stats(
                &outside,
                &outside_samples,
                receivers_per_packet,
                0,
                u64::MAX,
            ),
        }
    });

    Ok(BenchReport {
        clients: options.clients,
        speakers: options.speakers,
        duration: options.duration,
        voice: voice_stats(&sent, &samples, receivers_per_packet, 0, u64::MAX),
        upload,
        issued_token,
    })
}

#[cfg(test)]
mod tests {
    use vocal_client_core::ServerTrust;
    use vocal_server::{Config, ServerHandle, ServerOptions};

    use super::*;

    const PASSWORD: &str = "bench password";

    async fn server(dir: &std::path::Path) -> ServerHandle {
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "data_dir = \"data\"\nquic_listen = \"127.0.0.1:0\"\nhttp_listen = \"127.0.0.1:0\"\n",
        )
        .unwrap();
        let server = vocal_server::start(Config::load(&path).unwrap(), ServerOptions::default())
            .await
            .unwrap();
        vocal_server::accounts::create_user(
            server.db(),
            "bench",
            PASSWORD,
            &[vocal_server::perm::MEMBER],
        )
        .await
        .unwrap();
        server
    }

    fn options(server: &ServerHandle, seconds: f64) -> BenchOptions {
        BenchOptions {
            connect: ConnectOptions {
                server: server.local_addr().to_string(),
                trust: ServerTrust::Fingerprint(server.cert_fingerprint()),
                credentials: Credentials::Password {
                    username: "bench".to_owned(),
                    password: PASSWORD.to_owned(),
                    device_name: "bench".to_owned(),
                },
                chat: None,
            },
            clients: 10,
            speakers: 3,
            duration: Duration::from_secs_f64(seconds),
            channel: 1,
            upload: None,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn bench_measures_voice_during_an_upload() {
        let dir = tempfile::tempdir().unwrap();
        let server = server(dir.path()).await;
        let mut options = options(&server, 4.0);
        options.clients = 4;
        options.speakers = 2;
        // 2 MiB at 2 MiB/s: about one second inside the four.
        options.upload = Some(UploadOptions {
            bytes: 2 * 1024 * 1024,
            pace_mib_per_s: 2,
        });
        let report = run(options).await.unwrap();
        println!("{report}");
        let upload = report.upload.as_ref().expect("upload report");
        assert_eq!(upload.bytes, 2 * 1024 * 1024);
        assert!(upload.took >= Duration::from_millis(500), "{report}");
        assert!(upload.during.sent > 0 && upload.quiet.sent > 0, "{report}");
        assert_eq!(
            upload.during.sent + upload.quiet.sent,
            report.voice.sent,
            "{report}"
        );
        assert_eq!(report.voice.lost(), 0, "{report}");
        assert!(report.to_string().contains("during upload"), "{report}");
        server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn bench_runs_locally() {
        let dir = tempfile::tempdir().unwrap();
        let server = server(dir.path()).await;
        let report = run(options(&server, 2.0)).await.unwrap();
        println!("{report}");
        // 3 speakers for 2 s at 50 packets per second, each heard by 9 clients.
        assert!(report.voice.sent >= 3 * 90, "{report}");
        assert_eq!(report.voice.expected, report.voice.sent * 9);
        assert_eq!(report.voice.lost(), 0, "{report}");
        assert!(report.voice.p50 <= report.voice.p99);
        // One password login; the nine others used its token.
        assert_eq!(report.issued_token.as_ref().map(Vec::len), Some(32));
        let sessions: i64 = server
            .db()
            .call(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(sessions, 1);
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
