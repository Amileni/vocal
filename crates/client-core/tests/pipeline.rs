//! Voice pipeline end to end: WAV file → Opus → server → jitter buffer → mix → WAV file.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use tokio::sync::mpsc;
use vocal_audio::{
    AudioError, AudioProfile, AudioStage, CaptureBackend, FileCapture, FileSink,
    ProcessingSettings, StageChain,
};
use vocal_client_core::{
    Client, ClientEvent, LossSim, Pipeline, PipelineOptions, TransmitMode, VoiceInput,
};
use vocal_protocol::{FLAG_END_OF_TALK, VoiceHeader};

const SECONDS: f32 = 2.0;
/// 20 ms windows in the sent audio.
const SENT_WINDOWS: usize = (SECONDS * 50.0) as usize;

/// Gives every event to the pipeline, as an application would, and passes on the others.
async fn forward(
    mut events: mpsc::Receiver<ClientEvent>,
    input: VoiceInput,
    others: mpsc::UnboundedSender<ClientEvent>,
) {
    while let Some(event) = events.recv().await {
        input.observe(&event);
        if !matches!(event, ClientEvent::Voice { .. }) {
            let _ = others.send(event);
        }
    }
}

/// No processing: the tones arrive as they were sent.
fn off() -> ProcessingSettings {
    ProcessingSettings {
        enabled: false,
        ..ProcessingSettings::default()
    }
}

/// Only the voice activity detector: no stage changes the signal.
fn vad_only() -> ProcessingSettings {
    ProcessingSettings {
        enabled: true,
        noise_suppression: false,
        gain_control: false,
        echo_cancellation: false,
        ..ProcessingSettings::default()
    }
}

/// Relayed packets received by a member without a pipeline, with their arrival time.
type Received = Arc<Mutex<Vec<(Instant, VoiceHeader)>>>;

fn record(member: &mut Member) -> Received {
    let received: Received = Arc::default();
    let mut events = member.events.take().unwrap();
    let sink = received.clone();
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let ClientEvent::Voice { header, .. } = event {
                sink.lock().unwrap().push((Instant::now(), header));
            }
        }
    });
    received
}

/// The user id of `member`, from its first `State`.
async fn user_id(member: &mut Member) -> u64 {
    let session = member.client.session_id().unwrap();
    let events = member.events.as_mut().unwrap();
    let ClientEvent::State(state) = next_event(events).await else {
        panic!("the first event must be the state");
    };
    state
        .members
        .iter()
        .find(|m| m.session_id == session)
        .map(|m| m.user_id)
        .unwrap()
}

struct Member {
    client: Client,
    events: Option<mpsc::Receiver<ClientEvent>>,
}

async fn member(server: &TestServer, name: &str) -> Member {
    let (client, events) = connect(server.options(name).await).await;
    client.join(1).await.unwrap();
    Member {
        client,
        events: Some(events),
    }
}

/// Starts a listening pipeline writing to `out`.
fn listen(member: &mut Member, out: &Path, loss: Option<LossSim>) -> Pipeline {
    listen_with(member, out, loss, StageChain::default()).0
}

/// Also returns the events other than voice, `Speaking` included.
fn listen_with(
    member: &mut Member,
    out: &Path,
    loss: Option<LossSim>,
    playback_stages: StageChain,
) -> (Pipeline, mpsc::UnboundedReceiver<ClientEvent>) {
    let pipeline = Pipeline::start(
        &member.client,
        PipelineOptions {
            profile: AudioProfile::Voice,
            capture: None,
            playback: Some(Box::new(FileSink::new(out))),
            loss,
            playback_stages,
            processing: off(),
            ..PipelineOptions::default()
        },
    )
    .unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(forward(member.events.take().unwrap(), pipeline.input(), tx));
    (pipeline, rx)
}

/// Starts a talking pipeline reading `input`; returns it with its end-of-file flag.
fn talk(member: &Member, input: &Path) -> (Pipeline, Arc<AtomicBool>) {
    talk_with(member, input, TransmitMode::Continuous, off())
}

fn talk_with(
    member: &Member,
    input: &Path,
    transmit: TransmitMode,
    processing: ProcessingSettings,
) -> (Pipeline, Arc<AtomicBool>) {
    let capture = FileCapture::open(input).unwrap();
    let finished = capture.finished();
    let pipeline = Pipeline::start(
        &member.client,
        PipelineOptions {
            profile: AudioProfile::Voice,
            capture: Some(Box::new(capture)),
            transmit,
            processing,
            ..PipelineOptions::default()
        },
    )
    .unwrap();
    (pipeline, finished)
}

/// Waits for the end of each input file, ends the talk spurts and lets the audio drain.
async fn finish_talking(talkers: Vec<(Pipeline, Arc<AtomicBool>)>) {
    for (pipeline, finished) in &talkers {
        tokio::time::timeout(STEP, async {
            while !finished.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the input file was never read to the end");
        pipeline.end_talk();
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    for (pipeline, _) in talkers {
        pipeline.stop();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_exchange_a_tone() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (input, output) = (dir.path().join("in.wav"), dir.path().join("out.wav"));
    write_tone(&input, 440.0, 0.5, SECONDS);

    let alice = member(&server, "alice").await;
    let mut bob = member(&server, "bob").await;
    let listener = listen(&mut bob, &output, None);
    finish_talking(vec![talk(&alice, &input)]).await;
    listener.stop();

    let out = read_mono(&output);
    let with_tone = count_windows(&out, |w| rms(w) > 0.1 && tone_share(w, 440.0) > 0.5);
    assert!(
        with_tone * 100 >= SENT_WINDOWS * 80,
        "tone in {with_tone} of {SENT_WINDOWS} windows"
    );
    alice.client.close().await;
    bob.client.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn three_speakers_are_mixed() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.wav");
    let freqs = [300.0, 450.0, 600.0];
    let mut talkers = Vec::new();
    let mut members = Vec::new();
    for (i, freq) in freqs.iter().enumerate() {
        let input = dir.path().join(format!("in{i}.wav"));
        // 0.6 each: the sum reaches 1.8, so the mix must limit it.
        write_tone(&input, *freq, 0.6, SECONDS);
        members.push((member(&server, &format!("speaker{i}")).await, input));
    }
    let mut listener_member = member(&server, "listener").await;
    let listener = listen(&mut listener_member, &output, None);
    for (m, input) in &members {
        talkers.push(talk(m, input));
    }
    finish_talking(talkers).await;
    listener.stop();

    let out = read_mono(&output);
    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(peak <= 1.0, "mix exceeds [-1, 1]: peak {peak}");
    assert!(peak > 0.9, "the three voices were not summed: peak {peak}");
    let all_three = count_windows(&out, |w| freqs.iter().all(|&f| tone_share(w, f) > 0.1));
    assert!(
        all_three * 100 >= SENT_WINDOWS * 60,
        "three voices together in {all_three} of {SENT_WINDOWS} windows"
    );
    for (m, _) in members {
        m.client.close().await;
    }
    listener_member.client.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ten_percent_loss() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (input, output) = (dir.path().join("in.wav"), dir.path().join("out.wav"));
    write_tone(&input, 440.0, 0.5, SECONDS);

    let alice = member(&server, "alice").await;
    let mut bob = member(&server, "bob").await;
    let loss = LossSim {
        seed: 7,
        loss: 0.10,
        reorder: 0.02,
        jitter_ms: 10,
    };
    let listener = listen(&mut bob, &output, Some(loss));
    finish_talking(vec![talk(&alice, &input)]).await;
    listener.stop();

    let out = read_mono(&output);
    let not_silent = count_windows(&out, |w| rms(w) > 0.02);
    assert!(
        not_silent * 100 >= SENT_WINDOWS * 90,
        "sound in {not_silent} of {SENT_WINDOWS} windows"
    );
    alice.client.close().await;
    bob.client.close().await;
}

/// Multiplies every sample.
struct Scale(f32);

impl AudioStage for Scale {
    fn name(&self) -> &str {
        "scale"
    }

    fn process(&mut self, frame: &mut [f32], _channels: u16) {
        frame.iter_mut().for_each(|s| *s *= self.0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn playback_stage_changes_what_is_played() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (input, output) = (dir.path().join("in.wav"), dir.path().join("out.wav"));
    write_tone(&input, 440.0, 0.5, SECONDS);

    let alice = member(&server, "alice").await;
    let mut bob = member(&server, "bob").await;
    let mut stages = StageChain::default();
    stages.push(Box::new(Scale(0.25)));
    let (listener, _) = listen_with(&mut bob, &output, None, stages);
    finish_talking(vec![talk(&alice, &input)]).await;
    listener.stop();

    let out = read_mono(&output);
    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(peak < 0.2, "the stage did not scale the mix: peak {peak}");
    let with_tone = count_windows(&out, |w| rms(w) > 0.05 && tone_share(w, 440.0) > 0.5);
    assert!(
        with_tone * 100 >= SENT_WINDOWS * 80,
        "tone in {with_tone} of {SENT_WINDOWS} windows"
    );
    alice.client.close().await;
    bob.client.close().await;
}

fn count(received: &Received) -> usize {
    received.lock().unwrap().len()
}

fn ends(received: &Received) -> usize {
    received
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, h)| h.flags & FLAG_END_OF_TALK != 0)
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn ptt_released_sends_end_of_talk() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.wav");
    write_tone(&input, 440.0, 0.5, 5.0);

    let alice = member(&server, "alice").await;
    let mut bob = member(&server, "bob").await;
    let received = record(&mut bob);
    let (pipeline, _) = talk_with(&alice, &input, TransmitMode::PushToTalk, off());

    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(count(&received), 0, "sent while the key was released");

    pipeline.set_ptt(true);
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let while_pressed = count(&received);
    assert!(
        (80..=115).contains(&while_pressed),
        "{while_pressed} packets in 1 s"
    );
    assert_eq!(ends(&received), 0);

    pipeline.set_ptt(false);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after_release = count(&received);
    assert_eq!(ends(&received), 1, "one end of talk on release");
    let last = received.lock().unwrap().last().unwrap().1;
    assert_ne!(
        last.flags & FLAG_END_OF_TALK,
        0,
        "the last packet ends the talk"
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(count(&received), after_release, "sent after the release");

    // Switching to continuous sends at once.
    pipeline.set_transmit_mode(TransmitMode::Continuous);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(count(&received) > after_release + 20);
    pipeline.stop();
    alice.client.close().await;
    bob.client.close().await;
}

/// What is transmitted, which the voice activity detector alone does not say.
#[tokio::test(flavor = "multi_thread")]
async fn sending_follows_push_to_talk() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.wav");
    // 1 s of a tone, then silence.
    let mut samples = tone(440.0, 0.3, 1.0);
    samples.extend(vec![0.0; 3 * RATE]);
    write_samples(&input, &samples);
    let mut alice = member(&server, "alice").await;
    let (pipeline, _) = talk_with(&alice, &input, TransmitMode::PushToTalk, vad_only());
    let mut events = alice.events.take().unwrap();
    let mut wait = async |wanted: (bool, bool)| {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(ClientEvent::LocalActivity {
                    speaking, sending, ..
                }) = events.recv().await
                    && (speaking, sending) == wanted
                {
                    return;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no (speaking, sending) = {wanted:?}"));
    };
    // Speaking without the key, then the key held in silence, then released.
    wait((true, false)).await;
    wait((false, false)).await;
    pipeline.set_ptt(true);
    wait((false, true)).await;
    pipeline.set_ptt(false);
    wait((false, false)).await;
    pipeline.stop();
    alice.client.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_activity_opens_and_closes() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.wav");
    // 1 s of silence, 1 s of a tone at about -13 dBFS, 2 s of silence.
    let mut samples = vec![0.0; RATE];
    samples.extend(tone(440.0, 0.3, 1.0));
    samples.extend(vec![0.0; 2 * RATE]);
    write_samples(&input, &samples);

    let mut alice = member(&server, "alice").await;
    let mut bob = member(&server, "bob").await;
    let received = record(&mut bob);
    let started = Instant::now();
    let (pipeline, finished) = talk_with(&alice, &input, TransmitMode::VoiceActivity, vad_only());
    let mut alice_events = alice.events.take().unwrap();
    let mut levels = Vec::new();
    while !finished.load(Ordering::Acquire) {
        if let Ok(Some(ClientEvent::LocalActivity {
            speaking, level_db, ..
        })) = tokio::time::timeout(Duration::from_millis(100), alice_events.recv()).await
        {
            levels.push((speaking, level_db));
        }
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    pipeline.stop();

    let packets = received.lock().unwrap().clone();
    let first = packets.first().expect("nothing sent").0 - started;
    assert!(
        first >= Duration::from_millis(800),
        "sent during the silence: {first:?}"
    );
    // 1 s of voice and the 200 ms hold, at 100 frames a second (Voice profile: 10 ms).
    assert!(
        (100..=135).contains(&packets.len()),
        "{} packets",
        packets.len()
    );
    assert_eq!(ends(&received), 1);
    assert_ne!(packets.last().unwrap().1.flags & FLAG_END_OF_TALK, 0);

    assert!(
        levels.iter().any(|&(s, l)| s && l > -20.0),
        "no loud speaking activity: {levels:?}"
    );
    assert!(levels.iter().any(|&(s, _)| !s), "no silent activity");
    // At most every 50 ms, apart from the changes: about 4 s of capture.
    assert!(levels.len() <= 100, "{} activity events", levels.len());
    alice.client.close().await;
    bob.client.close().await;
}

/// Word starts are weaker than the threshold: what comes just before it opens is sent too.
#[tokio::test(flavor = "multi_thread")]
async fn voice_activity_sends_the_start_of_words() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.wav");
    // 0.5 s of silence, 30 ms of a tone under the threshold (−45 dBFS), 0.3 s above it.
    let mut samples = vec![0.0; RATE / 2];
    samples.extend(tone(440.0, 0.004, 0.03));
    samples.extend(tone(440.0, 0.3, 0.3));
    samples.extend(vec![0.0; RATE]);
    write_samples(&input, &samples);

    let alice = member(&server, "alice").await;
    let mut bob = member(&server, "bob").await;
    let output = dir.path().join("out.wav");
    let listener = listen(&mut bob, &output, None);
    let (pipeline, finished) = talk_with(&alice, &input, TransmitMode::VoiceActivity, vad_only());
    while !finished.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    pipeline.stop();
    listener.stop();

    let heard = read_mono(&output);
    let loud = heard.iter().position(|s| s.abs() > 0.1).unwrap();
    // 5 to 25 ms before the loud part, the weak start of the word is there.
    let start = &heard[loud - 25 * RATE / 1000..loud - 5 * RATE / 1000];
    let peak = start.iter().fold(0.0f32, |max, s| max.max(s.abs()));
    assert!(peak > 0.002, "the start of the word is missing: {peak}");
    alice.client.close().await;
    bob.client.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_channel_bitrate_applies_and_changes_during_a_call() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.wav");
    let mut seed = 1u32;
    let noise: Vec<f32> = (0..2 * RATE)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 131_072.0 - 0.25
        })
        .collect();
    write_samples(&input, &noise);

    let alice = member(&server, "alice").await;
    let mut bob = member(&server, "bob").await;
    let sizes: Arc<Mutex<Vec<usize>>> = Arc::default();
    let mut events = bob.events.take().unwrap();
    let sink = sizes.clone();
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let ClientEvent::Voice { payload, .. } = event {
                sink.lock().unwrap().push(payload.len());
            }
        }
    });
    let capture = FileCapture::open(&input).unwrap();
    let finished = capture.finished();
    let pipeline = Pipeline::start(
        &alice.client,
        PipelineOptions {
            capture: Some(Box::new(capture)),
            processing: off(),
            bitrate_kbps: 32,
            ..PipelineOptions::default()
        },
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    let before = sizes.lock().unwrap().len();
    pipeline.set_bitrate(192);
    while !finished.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    pipeline.stop();

    let sizes = sizes.lock().unwrap().clone();
    let mean = |s: &[usize]| s.iter().sum::<usize>() / s.len().max(1);
    let (low, high) = (mean(&sizes[..before]), mean(&sizes[before + 10..]));
    // 10 ms frames: 32 kb/s is 40 bytes, 192 kb/s is 240 bytes.
    assert!((25..=60).contains(&low), "{low} bytes at 32 kb/s");
    assert!((180..=300).contains(&high), "{high} bytes at 192 kb/s");
    alice.client.close().await;
    bob.client.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn user_volume_scales_and_mutes() {
    let mut server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (input, output) = (dir.path().join("in.wav"), dir.path().join("out.wav"));
    write_tone(&input, 440.0, 0.5, 1.5);

    let mut alice = member(&server, "alice").await;
    let alice_id = user_id(&mut alice).await;
    let mut bob = member(&server, "bob").await;
    let (listener, mut bob_events) = listen_with(&mut bob, &output, None, StageChain::default());
    listener.set_user_volume(alice_id, 0.25);
    finish_talking(vec![talk(&alice, &input)]).await;

    // After a reconnection the sessions change but the volume follows the user.
    let mut alice_events = alice.events.take().unwrap();
    server.stop().await;
    server.restart().await;
    wait_event(&mut alice_events, |e| matches!(e, ClientEvent::Reconnected)).await;
    tokio::time::timeout(STEP, async {
        while let Some(e) = bob_events.recv().await {
            if matches!(e, ClientEvent::Reconnected) {
                return;
            }
        }
    })
    .await
    .unwrap();
    // Bob learns Alice's new session from her Member event or the state.
    tokio::time::sleep(Duration::from_millis(300)).await;
    finish_talking(vec![talk(&alice, &input)]).await;

    listener.set_user_volume(alice_id, 0.0);
    finish_talking(vec![talk(&alice, &input)]).await;
    listener.stop();

    let out = read_mono(&output);
    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(peak < 0.2, "the volume was not applied: peak {peak}");
    // Two scaled talks of 75 windows each; the muted one adds none.
    let with_tone = count_windows(&out, |w| rms(w) > 0.04 && tone_share(w, 440.0) > 0.5);
    assert!(
        (110..=170).contains(&with_tone),
        "tone in {with_tone} windows"
    );
    alice.client.close().await;
    bob.client.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speaking_events_follow_voice() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (input, output) = (dir.path().join("in.wav"), dir.path().join("out.wav"));
    write_tone(&input, 440.0, 0.5, 6.0);

    let alice = member(&server, "alice").await;
    let alice_session = alice.client.session_id().unwrap();
    let mut bob = member(&server, "bob").await;
    let (listener, mut bob_events) = listen_with(&mut bob, &output, None, StageChain::default());
    let speaking = async |events: &mut mpsc::UnboundedReceiver<ClientEvent>| loop {
        let event = tokio::time::timeout(STEP, events.recv())
            .await
            .expect("no speaking event")
            .unwrap();
        if let ClientEvent::Speaking { session_id, active } = event {
            assert_eq!(session_id, alice_session);
            return (Instant::now(), active);
        }
    };

    let (pipeline, _) = talk_with(&alice, &input, TransmitMode::PushToTalk, off());
    pipeline.set_ptt(true);
    assert!(
        speaking(&mut bob_events).await.1,
        "start on the first packet"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let released = Instant::now();
    pipeline.set_ptt(false);
    let (at, active) = speaking(&mut bob_events).await;
    assert!(!active);
    assert!(
        at - released < Duration::from_millis(250),
        "end of talk is immediate"
    );

    pipeline.set_ptt(true);
    assert!(speaking(&mut bob_events).await.1);
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Gone without an end of talk: the 300 ms timeout ends it.
    let gone = Instant::now();
    pipeline.stop();
    let (at, active) = speaking(&mut bob_events).await;
    assert!(!active);
    let waited = at - gone;
    assert!(
        waited >= Duration::from_millis(250) && waited < Duration::from_millis(1000),
        "stopped after {waited:?}"
    );
    listener.stop();
    alice.client.close().await;
    bob.client.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn switch_devices_keeps_session() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (dir.path().join("a.wav"), dir.path().join("b.wav"));
    let output = dir.path().join("out.wav");
    write_tone(&first, 440.0, 0.5, 1.5);
    write_tone(&second, 660.0, 0.5, 1.5);

    let mut alice = member(&server, "alice").await;
    let session = alice.client.session_id().unwrap();
    let mut alice_events = alice.events.take().unwrap();
    let mut bob = member(&server, "bob").await;
    let listener = listen(&mut bob, &output, None);

    let (pipeline, finished) = talk(&alice, &first);
    tokio::time::timeout(STEP, async {
        while !finished.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let capture = FileCapture::open(&second).unwrap();
    let finished = capture.finished();
    pipeline
        .switch_devices(
            Box::new(capture),
            Box::new(FileSink::new(&dir.path().join("alice.wav"))),
        )
        .unwrap();
    tokio::time::timeout(STEP, async {
        while !finished.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    pipeline.end_talk();
    tokio::time::sleep(Duration::from_millis(500)).await;
    pipeline.stop();
    listener.stop();

    assert_eq!(alice.client.session_id(), Some(session));
    while let Ok(event) = alice_events.try_recv() {
        assert!(
            !matches!(event, ClientEvent::Reconnecting),
            "the switch reconnected"
        );
    }
    let out = read_mono(&output);
    let low = count_windows(&out, |w| rms(w) > 0.1 && tone_share(w, 440.0) > 0.5);
    let high = count_windows(&out, |w| rms(w) > 0.1 && tone_share(w, 660.0) > 0.5);
    assert!(
        low >= 60 && high >= 60,
        "440 Hz in {low}, 660 Hz in {high} windows"
    );
    alice.client.close().await;
    bob.client.close().await;
}

/// A microphone that cannot be opened.
struct BrokenCapture;

impl CaptureBackend for BrokenCapture {
    fn start(&mut self, _channels: u16, _sink: rtrb::Producer<f32>) -> Result<(), AudioError> {
        Err(AudioError::Device("unplugged".to_owned()))
    }

    fn stop(&mut self) {}
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_switch_keeps_the_old_devices() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let (input, output) = (dir.path().join("in.wav"), dir.path().join("out.wav"));
    write_tone(&input, 440.0, 0.5, 3.0);

    let alice = member(&server, "alice").await;
    let mut bob = member(&server, "bob").await;
    let listener = listen(&mut bob, &output, None);
    let talker = talk(&alice, &input);
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let switched = listener.switch_devices(
        Box::new(BrokenCapture),
        Box::new(FileSink::new(&dir.path().join("new.wav"))),
    );
    assert!(switched.is_err());
    finish_talking(vec![talker]).await;
    listener.stop();

    // The old sink kept recording after the failed switch.
    let out = read_mono(&output);
    let with_tone = count_windows(&out, |w| rms(w) > 0.1 && tone_share(w, 440.0) > 0.5);
    assert!(with_tone >= 120, "tone in {with_tone} of 150 windows");
    alice.client.close().await;
    bob.client.close().await;
}

/// Clicks every `PERIOD`, written at real-time pace like a microphone; records when each
/// click is written.
struct ClickCapture {
    sent: Arc<Mutex<Vec<Instant>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Reads like a speaker, 10 ms at a time in real time; records when each click is read.
struct ClickSink {
    heard: Arc<Mutex<Vec<Instant>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

const CLICK_PERIOD_TICKS: u32 = 50;
const TICK: Duration = Duration::from_millis(10);

fn wait_until(start: Instant, tick: u32) {
    let due = start + TICK * tick;
    if let Some(left) = due.checked_duration_since(Instant::now()) {
        std::thread::sleep(left);
    }
}

impl CaptureBackend for ClickCapture {
    fn start(&mut self, channels: u16, mut sink: rtrb::Producer<f32>) -> Result<(), AudioError> {
        let (sent, stop) = (self.sent.clone(), self.stop.clone());
        self.thread = Some(std::thread::spawn(move || {
            let start = Instant::now();
            let mut tick = 0u32;
            while !stop.load(Ordering::Acquire) {
                let click = tick % CLICK_PERIOD_TICKS == 10;
                for i in 0..480 {
                    // A 2 ms burst of a 1 kHz tone: survives Opus.
                    let value = if click && i < 96 {
                        0.8 * (i as f32 * std::f32::consts::TAU / 48.0).sin()
                    } else {
                        0.0
                    };
                    for _ in 0..channels {
                        let _ = sink.push(value);
                    }
                }
                if click {
                    sent.lock().unwrap().push(Instant::now());
                }
                tick += 1;
                wait_until(start, tick);
            }
        }));
        Ok(())
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl vocal_audio::PlaybackBackend for ClickSink {
    fn start(&mut self, channels: u16, mut source: rtrb::Consumer<f32>) -> Result<(), AudioError> {
        let (heard, stop) = (self.heard.clone(), self.stop.clone());
        self.thread = Some(std::thread::spawn(move || {
            let start = Instant::now();
            let mut tick = 0u32;
            let mut loud_before = false;
            while !stop.load(Ordering::Acquire) {
                let mut loud = false;
                for _ in 0..480 * usize::from(channels) {
                    if source.pop().unwrap_or(0.0).abs() > 0.2 {
                        loud = true;
                    }
                }
                if loud && !loud_before {
                    heard.lock().unwrap().push(Instant::now());
                }
                loud_before = loud;
                tick += 1;
                wait_until(start, tick);
            }
        }));
        Ok(())
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

/// Time from a sample entering the talker's capture ring to the same sample leaving the
/// listener's playback ring: the software part of mouth-to-ear latency (M-03), without the
/// devices' own buffers.
#[tokio::test(flavor = "multi_thread")]
async fn software_latency() {
    let server = TestServer::start().await;
    let alice = member(&server, "alice").await;
    let mut bob = member(&server, "bob").await;
    let heard: Arc<Mutex<Vec<Instant>>> = Arc::default();
    let listener = Pipeline::start(
        &bob.client,
        PipelineOptions {
            profile: AudioProfile::Voice,
            playback: Some(Box::new(ClickSink {
                heard: heard.clone(),
                stop: Arc::default(),
                thread: None,
            })),
            processing: off(),
            ..PipelineOptions::default()
        },
    )
    .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    tokio::spawn(forward(bob.events.take().unwrap(), listener.input(), tx));
    let sent: Arc<Mutex<Vec<Instant>>> = Arc::default();
    let talker = Pipeline::start(
        &alice.client,
        PipelineOptions {
            profile: AudioProfile::Voice,
            capture: Some(Box::new(ClickCapture {
                sent: sent.clone(),
                stop: Arc::default(),
                thread: None,
            })),
            transmit: TransmitMode::Continuous,
            processing: off(),
            ..PipelineOptions::default()
        },
    )
    .unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    talker.stop();
    listener.stop();
    let sent = sent.lock().unwrap().clone();
    let heard = heard.lock().unwrap().clone();
    let mut delays: Vec<f64> = sent
        .iter()
        .filter_map(|s| {
            heard
                .iter()
                .find(|h| **h > *s && **h - *s < Duration::from_millis(400))
                .map(|h| (*h - *s).as_secs_f64() * 1000.0)
        })
        .collect();
    delays.sort_by(f64::total_cmp);
    eprintln!(
        "sent {} heard {} delays ms {delays:.1?}",
        sent.len(),
        heard.len()
    );
    // The first click can go out before the listener plays; a slow machine may lose a few.
    assert!(
        delays.len() * 4 >= sent.len() * 3,
        "only {} of {} clicks heard",
        delays.len(),
        sent.len()
    );
    // About 50 ms here (20 ms jitter buffer target, 30 ms kept ahead of the speakers, Opus);
    // the bound leaves room for a slow CI machine.
    let median = delays[delays.len() / 2];
    assert!(median < 100.0, "software latency {median:.1} ms");
}

/// What a listener receives, by sequence number, while someone speaks from `input`, with a
/// sound playing on the speaker's own device or not.
async fn packets_of(
    server: &TestServer,
    input: &Path,
    run: &str,
    sound: bool,
) -> BTreeMap<u16, Vec<u8>> {
    let alice = member(server, &format!("alice{run}")).await;
    let mut bob = member(server, &format!("bob{run}")).await;
    let packets: Arc<Mutex<BTreeMap<u16, Vec<u8>>>> = Arc::default();
    let sink = packets.clone();
    let mut events = bob.events.take().unwrap();
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let ClientEvent::Voice {
                header, payload, ..
            } = event
            {
                sink.lock().unwrap().insert(header.seq, payload.to_vec());
            }
        }
    });
    let output = input.with_extension(format!("{run}.wav"));
    let capture = FileCapture::open(input).unwrap();
    let finished = capture.finished();
    let pipeline = Pipeline::start(
        &alice.client,
        PipelineOptions {
            capture: Some(Box::new(capture)),
            playback: Some(Box::new(FileSink::new(&output))),
            processing: off(),
            ..PipelineOptions::default()
        },
    )
    .unwrap();
    if sound {
        for _ in 0..4 {
            pipeline.play(Arc::from(vec![0.7f32; 48_000]), 1.0);
        }
    }
    finish_talking(vec![(pipeline, finished)]).await;
    let heard = read_mono(&output).iter().any(|s| s.abs() > 0.5);
    assert_eq!(heard, sound, "played on the own device only");
    alice.client.close().await;
    bob.client.close().await;
    packets.lock().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn sounds_are_never_sent() {
    let server = TestServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.wav");
    write_tone(&input, 440.0, 0.3, 1.0);
    let quiet = packets_of(&server, &input, "1", false).await;
    let with_sound = packets_of(&server, &input, "2", true).await;
    // The first packets can arrive before the server knows of the join.
    let both: Vec<_> = quiet
        .iter()
        .filter_map(|(seq, payload)| Some((payload, with_sound.get(seq)?)))
        .collect();
    assert!(both.len() > 30, "{} packets to compare", both.len());
    assert!(both.iter().all(|(quiet, sound)| quiet == sound));
}
