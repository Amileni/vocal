//! Voice pipeline end to end: WAV file → Opus → server → jitter buffer → mix → WAV file.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::*;
use tokio::sync::mpsc;
use vocal_audio::{AudioProfile, AudioStage, FileCapture, FileSink, StageChain};
use vocal_client_core::{Client, ClientEvent, LossSim, Pipeline, PipelineOptions, VoiceInput};

const SECONDS: f32 = 2.0;
/// 20 ms windows in the sent audio.
const SENT_WINDOWS: usize = (SECONDS * 50.0) as usize;

/// Forwards relayed voice to the pipeline, as an application would.
async fn forward(mut events: mpsc::Receiver<ClientEvent>, input: VoiceInput) {
    while let Some(event) = events.recv().await {
        match event {
            ClientEvent::Voice {
                speaker,
                header,
                payload,
            } => input.push(speaker, header, &payload),
            ClientEvent::Member(m) if !m.connected => input.forget(m.session_id),
            _ => {}
        }
    }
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
    listen_with(member, out, loss, StageChain::default())
}

fn listen_with(
    member: &mut Member,
    out: &Path,
    loss: Option<LossSim>,
    playback_stages: StageChain,
) -> Pipeline {
    let pipeline = Pipeline::start(
        &member.client,
        PipelineOptions {
            profile: AudioProfile::Voice,
            capture: None,
            playback: Some(Box::new(FileSink::new(out))),
            loss,
            playback_stages,
        },
    )
    .unwrap();
    tokio::spawn(forward(member.events.take().unwrap(), pipeline.input()));
    pipeline
}

/// Starts a talking pipeline reading `input`; returns it with its end-of-file flag.
fn talk(member: &Member, input: &Path) -> (Pipeline, Arc<AtomicBool>) {
    let capture = FileCapture::open(input).unwrap();
    let finished = capture.finished();
    let pipeline = Pipeline::start(
        &member.client,
        PipelineOptions {
            profile: AudioProfile::Voice,
            capture: Some(Box::new(capture)),
            playback: None,
            loss: None,
            playback_stages: StageChain::default(),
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
    let listener = listen_with(&mut bob, &output, None, stages);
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
