//! Voice pipeline: capture → Opus → datagrams, and datagrams → jitter buffers → Opus → mix →
//! playback (`docs/spec/04-audio.md`).
//!
//! Encoding, decoding and mixing run on two threads of their own. The backends' threads only
//! see the ring buffers. The playback backend sets the pace: the mixer keeps its ring filled
//! with a few frames, so the jitter buffers are read at the device's clock.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use vocal_audio::{
    AudioError, AudioProfile, CaptureBackend, Decoder, Encoder, JitterBuffer, PlaybackBackend,
    Playout, SAMPLE_RATE, StageChain, VoicePacket, settings,
};
use vocal_protocol::{FLAG_END_OF_TALK, FLAG_STEREO, VoiceHeader};

use crate::sim::Impairment;
use crate::{Client, ClientError, LossSim, VoiceSender};

/// How often the pipeline threads look at their ring buffers.
const POLL: Duration = Duration::from_millis(2);
/// Capture ring: 1 s.
const CAPTURE_RING_MS: usize = 1000;
/// Playback ring: 200 ms of room; the mixer keeps 3 frames in it.
const PLAYBACK_RING_MS: usize = 200;
const PLAYBACK_FILL_FRAMES: usize = 3;
/// A speaker silent for this long is forgotten (decoder and jitter buffer).
const SPEAKER_IDLE: Duration = Duration::from_secs(5);
/// Received packets waiting for the mixer, at most.
const INBOUND_MAX: usize = 1000;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the pipeline plays and captures.
pub struct PipelineOptions {
    /// The voice channel's profile.
    pub profile: AudioProfile,
    /// `None`: listen only.
    pub capture: Option<Box<dyn CaptureBackend>>,
    /// `None`: talk only; received voice is ignored.
    pub playback: Option<Box<dyn PlaybackBackend>>,
    /// Impairments applied to received packets, for tests.
    pub loss: Option<LossSim>,
    /// Stages applied to the mix before playback, in order (empty in phase 2; decision D13).
    pub playback_stages: StageChain,
}

struct Pending {
    due: Duration,
    speaker: u32,
    packet: VoicePacket,
}

struct Inbound {
    active: bool,
    queue: Vec<Pending>,
    forgotten: Vec<u32>,
    sim: Option<Impairment>,
    frame: Duration,
}

/// Where received voice enters the pipeline. Cheap to clone.
#[derive(Clone)]
pub struct VoiceInput {
    inbound: Arc<Mutex<Inbound>>,
    epoch: Instant,
}

impl VoiceInput {
    /// One relayed packet ([`crate::ClientEvent::Voice`]).
    pub fn push(&self, speaker: u32, header: VoiceHeader, payload: &[u8]) {
        let now = self.epoch.elapsed();
        let mut inbound = lock(&self.inbound);
        if !inbound.active || inbound.queue.len() >= INBOUND_MAX {
            return;
        }
        let frame = inbound.frame;
        let due = match inbound.sim.as_mut() {
            Some(sim) => match sim.delay(frame) {
                Some(delay) => now + delay,
                None => return,
            },
            None => now,
        };
        inbound.queue.push(Pending {
            due,
            speaker,
            packet: VoicePacket {
                seq: header.seq,
                timestamp: header.timestamp,
                end_of_talk: header.flags & FLAG_END_OF_TALK != 0,
                payload: payload.to_vec(),
            },
        });
    }

    /// The speaker left: drop its state.
    pub fn forget(&self, speaker: u32) {
        lock(&self.inbound).forgotten.push(speaker);
    }
}

/// A running pipeline. Dropping it stops everything.
pub struct Pipeline {
    stop: Arc<AtomicBool>,
    end_talk: Arc<AtomicBool>,
    input: VoiceInput,
    threads: Vec<JoinHandle<()>>,
    capture: Option<Box<dyn CaptureBackend>>,
    playback: Option<Box<dyn PlaybackBackend>>,
}

impl Pipeline {
    pub fn start(client: &Client, options: PipelineOptions) -> Result<Self, ClientError> {
        let profile = settings(options.profile);
        let channels = profile.channels;
        let frame_len = profile.frame_samples * usize::from(channels);
        let per_ms = SAMPLE_RATE as usize / 1000 * usize::from(channels);
        let epoch = Instant::now();
        let mut pipeline = Pipeline {
            stop: Arc::new(AtomicBool::new(false)),
            end_talk: Arc::new(AtomicBool::new(false)),
            input: VoiceInput {
                inbound: Arc::new(Mutex::new(Inbound {
                    active: false,
                    queue: Vec::new(),
                    forgotten: Vec::new(),
                    sim: options.loss.map(Impairment::new),
                    frame: Duration::from_micros(
                        profile.frame_samples as u64 * 1_000_000 / u64::from(SAMPLE_RATE),
                    ),
                })),
                epoch,
            },
            threads: Vec::new(),
            capture: None,
            playback: None,
        };

        if let Some(mut playback) = options.playback {
            let (producer, consumer) = rtrb::RingBuffer::new(PLAYBACK_RING_MS * per_ms);
            playback.start(channels, consumer)?;
            pipeline.playback = Some(playback);
            let mixer = Mixer {
                inbound: pipeline.input.inbound.clone(),
                epoch,
                stop: pipeline.stop.clone(),
                out: producer,
                profile: options.profile,
                frame_len,
                fill: PLAYBACK_FILL_FRAMES * frame_len,
                stages: options.playback_stages,
                channels,
            };
            pipeline
                .threads
                .push(spawn("vocal-mixer", move || mixer.run())?);
            lock(&pipeline.input.inbound).active = true;
        }

        if let Some(mut capture) = options.capture {
            let encoder = Encoder::new(options.profile)?;
            let (producer, consumer) = rtrb::RingBuffer::new(CAPTURE_RING_MS * per_ms);
            capture.start(channels, producer)?;
            pipeline.capture = Some(capture);
            let talker = Talker {
                input: consumer,
                encoder,
                sender: client.voice_sender(),
                stop: pipeline.stop.clone(),
                end_talk: pipeline.end_talk.clone(),
                frame_samples: profile.frame_samples,
                frame_len,
                flags: if channels == 2 { FLAG_STEREO } else { 0 },
            };
            pipeline
                .threads
                .push(spawn("vocal-talker", move || talker.run())?);
        }
        Ok(pipeline)
    }

    /// Where to push received voice.
    pub fn input(&self) -> VoiceInput {
        self.input.clone()
    }

    /// Sends what is left of the input, padded to a frame, with the end-of-talk flag.
    pub fn end_talk(&self) {
        self.end_talk.store(true, Ordering::Release);
    }

    pub fn stop(self) {}
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(capture) = self.capture.as_mut() {
            capture.stop();
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        if let Some(playback) = self.playback.as_mut() {
            playback.stop();
        }
    }
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>, ClientError> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map_err(|e| ClientError::Audio(AudioError::Device(e.to_string())))
}

/// Encodes captured frames and sends them.
struct Talker {
    input: rtrb::Consumer<f32>,
    encoder: Encoder,
    sender: VoiceSender,
    stop: Arc<AtomicBool>,
    end_talk: Arc<AtomicBool>,
    frame_samples: usize,
    frame_len: usize,
    flags: u8,
}

impl Talker {
    fn run(mut self) {
        let mut pcm = vec![0.0f32; self.frame_len];
        let mut packet = Vec::with_capacity(vocal_protocol::MAX_VOICE_PAYLOAD);
        let mut header = VoiceHeader {
            flags: self.flags,
            seq: 0,
            timestamp: 0,
        };
        let mut talking = false;
        while !self.stop.load(Ordering::Acquire) {
            while self.input.slots() >= self.frame_len {
                self.fill(&mut pcm);
                self.send(&mut header, &pcm, &mut packet, 0);
                talking = true;
            }
            if self.end_talk.swap(false, Ordering::AcqRel) && talking {
                self.fill(&mut pcm);
                self.send(&mut header, &pcm, &mut packet, FLAG_END_OF_TALK);
                talking = false;
            }
            std::thread::sleep(POLL);
        }
    }

    /// Up to one frame from the input, padded with silence.
    fn fill(&mut self, pcm: &mut [f32]) {
        for sample in pcm.iter_mut() {
            *sample = self.input.pop().unwrap_or(0.0);
        }
    }

    fn send(&mut self, header: &mut VoiceHeader, pcm: &[f32], packet: &mut Vec<u8>, extra: u8) {
        if self.encoder.encode(pcm, packet).is_ok() {
            let h = VoiceHeader {
                flags: header.flags | extra,
                ..*header
            };
            // Reconnecting: the frame is lost, never queued.
            let _ = self.sender.send(h, packet);
        }
        header.seq = header.seq.wrapping_add(1);
        header.timestamp = header
            .timestamp
            .wrapping_add(u32::try_from(self.frame_samples).unwrap_or(u32::MAX));
    }
}

/// One remote speaker.
struct Speaker {
    jitter: JitterBuffer,
    decoder: Decoder,
    silent: Duration,
}

/// Reads the jitter buffers at the playback pace, decodes and mixes.
struct Mixer {
    inbound: Arc<Mutex<Inbound>>,
    epoch: Instant,
    stop: Arc<AtomicBool>,
    out: rtrb::Producer<f32>,
    profile: AudioProfile,
    frame_len: usize,
    fill: usize,
    stages: StageChain,
    channels: u16,
}

impl Mixer {
    fn run(mut self) {
        let profile = settings(self.profile);
        let frame_duration = Duration::from_micros(
            profile.frame_samples as u64 * 1_000_000 / u64::from(SAMPLE_RATE),
        );
        let mut speakers: HashMap<u32, Speaker> = HashMap::new();
        let mut due = Vec::new();
        let mut mix = vec![0.0f32; self.frame_len];
        let mut decoded = vec![0.0f32; self.frame_len];
        while !self.stop.load(Ordering::Acquire) {
            {
                let mut inbound = lock(&self.inbound);
                for speaker in inbound.forgotten.drain(..) {
                    speakers.remove(&speaker);
                }
                let now = self.epoch.elapsed();
                let mut i = 0;
                while i < inbound.queue.len() {
                    if inbound.queue[i].due <= now {
                        due.push(inbound.queue.swap_remove(i));
                    } else {
                        i += 1;
                    }
                }
            }
            due.sort_by_key(|p: &Pending| p.due);
            for p in due.drain(..) {
                let speaker = match speakers.entry(p.speaker) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let Ok(decoder) = Decoder::new(profile.channels) else {
                            continue;
                        };
                        e.insert(Speaker {
                            jitter: JitterBuffer::new(
                                u32::try_from(profile.frame_samples).unwrap_or(u32::MAX),
                            ),
                            decoder,
                            silent: Duration::ZERO,
                        })
                    }
                };
                speaker.jitter.push(p.packet, p.due);
            }

            while self.out.buffer().capacity() - self.out.slots() < self.fill {
                mix.fill(0.0);
                for speaker in speakers.values_mut() {
                    if speaker.render(&mut decoded) {
                        speaker.silent = Duration::ZERO;
                        for (m, d) in mix.iter_mut().zip(&decoded) {
                            *m += d;
                        }
                    } else {
                        speaker.silent += frame_duration;
                    }
                }
                self.stages.process(&mut mix, self.channels);
                for sample in &mix {
                    // Hard limit: the sum of several voices stays within [-1, 1].
                    if self.out.push(sample.clamp(-1.0, 1.0)).is_err() {
                        break;
                    }
                }
            }
            speakers.retain(|_, s| s.silent < SPEAKER_IDLE);
            std::thread::sleep(POLL);
        }
    }
}

impl Speaker {
    /// Decodes the next frame into `out`; `false` when there is nothing to play.
    fn render(&mut self, out: &mut [f32]) -> bool {
        out.fill(0.0);
        let decoded = match self.jitter.pop() {
            Playout::Packet(payload) => self.decoder.decode(Some(&payload), false, out),
            Playout::Fec(next) => self.decoder.decode(Some(&next), true, out),
            Playout::Conceal => self.decoder.decode(None, false, out),
            Playout::Silence => return false,
        };
        if decoded.is_err() {
            out.fill(0.0);
        }
        true
    }
}
