//! Voice pipeline: capture → Opus → datagrams, and datagrams → jitter buffers → Opus → mix →
//! playback (`docs/spec/04-audio.md`).
//!
//! Encoding, decoding and mixing run on two threads of their own. The backends' threads only
//! see the ring buffers. The playback backend sets the pace: the mixer keeps its ring filled
//! with a few frames, so the jitter buffers are read at the device's clock.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::WeakSender;
use vocal_audio::{
    AudioError, AudioProfile, CaptureBackend, Decoder, Encoder, JitterBuffer, PlaybackBackend,
    Playout, ProcessingSettings, Processor, SAMPLE_RATE, StageChain, VoicePacket, settings,
};
use vocal_protocol::{FLAG_END_OF_TALK, FLAG_STEREO, VoiceHeader};

use crate::sim::Impairment;
use crate::sounds::SoundMix;
use crate::transmit::SharedMode;
use crate::volume::Volumes;
use crate::{Client, ClientError, ClientEvent, LossSim, TransmitMode, VoiceSender};

/// How often the pipeline threads look at their ring buffers.
const POLL: Duration = Duration::from_millis(2);
/// Capture ring: 1 s.
const CAPTURE_RING_MS: usize = 1000;
/// Playback ring: 200 ms of room; the mixer keeps 3 frames in it.
const PLAYBACK_RING_MS: usize = 200;
const PLAYBACK_FILL_FRAMES: usize = 3;
/// What was played, for echo cancellation: 200 ms of room. Older audio is skipped.
const REFERENCE_RING_MS: usize = 200;
/// A speaker silent for this long is forgotten (decoder and jitter buffer).
const SPEAKER_IDLE: Duration = Duration::from_secs(5);
/// A speaker with no packet for this long has stopped speaking.
const SPEAKING_TIMEOUT: Duration = Duration::from_millis(300);
/// [`ClientEvent::LocalActivity`] at most this often, apart from speaking changes.
const ACTIVITY_INTERVAL: Duration = Duration::from_millis(50);
/// Sent from before voice activity opened, so that the start of a word is not cut. The other
/// side plays a new talk spurt after about 20 ms anyway: this adds about 10 ms to it.
const PREROLL_MS: usize = 30;
/// Received packets waiting for the mixer, at most.
const INBOUND_MAX: usize = 1000;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the pipeline plays and captures.
pub struct PipelineOptions {
    /// The voice channel's profile.
    pub profile: AudioProfile,
    /// The voice channel's `bitrate_kbps`; `0`: the profile's own.
    pub bitrate_kbps: u32,
    /// `None`: listen only, until [`Pipeline::switch_devices`].
    pub capture: Option<Box<dyn CaptureBackend>>,
    /// `None`: talk only, until [`Pipeline::switch_devices`]; received voice is ignored.
    pub playback: Option<Box<dyn PlaybackBackend>>,
    /// Impairments applied to received packets, for tests.
    pub loss: Option<LossSim>,
    /// Stages applied to the mix before playback, in order (empty in phase 2; decision D13).
    pub playback_stages: StageChain,
    /// Stages applied to the microphone after the built-in processing (decision D13).
    pub capture_stages: StageChain,
    /// Echo cancellation, noise suppression, gain control and voice activity threshold.
    pub processing: ProcessingSettings,
    /// When the microphone is sent.
    pub transmit: TransmitMode,
}

impl Default for PipelineOptions {
    /// Voice profile, no devices, every processing stage on, continuous transmission.
    fn default() -> Self {
        Self {
            profile: AudioProfile::Voice,
            bitrate_kbps: 0,
            capture: None,
            playback: None,
            loss: None,
            playback_stages: StageChain::default(),
            capture_stages: StageChain::default(),
            processing: ProcessingSettings::default(),
            transmit: TransmitMode::default(),
        }
    }
}

/// Reports pipeline events in the client's event channel. Never waits: an event is dropped
/// when the application falls behind, and nothing is sent once the client is gone.
#[derive(Clone)]
struct Events(WeakSender<ClientEvent>);

impl Events {
    fn emit(&self, event: ClientEvent) {
        if let Some(sender) = self.0.upgrade() {
            let _ = sender.try_send(event);
        }
    }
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
    volumes: Volumes,
}

/// Where received voice enters the pipeline. Cheap to clone.
#[derive(Clone)]
pub struct VoiceInput {
    inbound: Arc<Mutex<Inbound>>,
    epoch: Instant,
}

impl VoiceInput {
    /// Hands one client event to the pipeline: voice is played, and the state and member
    /// events tell which user each speaker is (for [`Pipeline::set_user_volume`]). Give it
    /// every event.
    pub fn observe(&self, event: &ClientEvent) {
        match event {
            ClientEvent::Voice {
                speaker,
                header,
                payload,
            } => self.push(*speaker, *header, payload),
            ClientEvent::State(state) => {
                let mut inbound = lock(&self.inbound);
                let gone = inbound.volumes.state(state);
                inbound.forgotten.extend(gone);
            }
            ClientEvent::Member(member) => {
                let mut inbound = lock(&self.inbound);
                if inbound.volumes.member(member) {
                    inbound.forgotten.push(member.session_id);
                }
            }
            _ => {}
        }
    }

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

/// What the application changes while the pipeline runs. The threads read it without
/// waiting: atomics, and slots they look at with `try_lock`.
struct Control {
    stop: AtomicBool,
    end_talk: AtomicBool,
    mode: SharedMode,
    ptt: AtomicBool,
    bitrate_kbps: AtomicU32,
    processing: Mutex<Option<ProcessingSettings>>,
    new_input: Mutex<Option<rtrb::Consumer<f32>>>,
    new_output: Mutex<Option<rtrb::Producer<f32>>>,
    /// Sounds to start, with their gain.
    sounds: Mutex<Vec<(Arc<[f32]>, f32)>>,
}

#[derive(Default)]
struct Devices {
    capture: Option<Box<dyn CaptureBackend>>,
    playback: Option<Box<dyn PlaybackBackend>>,
}

/// A running pipeline. Dropping it stops everything.
pub struct Pipeline {
    control: Arc<Control>,
    input: VoiceInput,
    threads: Vec<JoinHandle<()>>,
    devices: Mutex<Devices>,
    channels: u16,
    per_ms: usize,
}

impl Pipeline {
    pub fn start(client: &Client, options: PipelineOptions) -> Result<Self, ClientError> {
        let profile = settings(options.profile);
        let channels = profile.channels;
        let frame_len = profile.frame_samples * usize::from(channels);
        let per_ms = SAMPLE_RATE as usize / 1000 * usize::from(channels);
        let epoch = Instant::now();
        let events = Events(client.event_sender());
        let encoder = Encoder::with_bitrate(options.profile, options.bitrate_kbps)?;
        let mut pipeline = Pipeline {
            control: Arc::new(Control {
                stop: AtomicBool::new(false),
                end_talk: AtomicBool::new(false),
                mode: SharedMode::new(options.transmit),
                ptt: AtomicBool::new(false),
                bitrate_kbps: AtomicU32::new(options.bitrate_kbps),
                processing: Mutex::new(None),
                new_input: Mutex::new(None),
                new_output: Mutex::new(None),
                sounds: Mutex::new(Vec::new()),
            }),
            input: VoiceInput {
                inbound: Arc::new(Mutex::new(Inbound {
                    active: false,
                    queue: Vec::new(),
                    forgotten: Vec::new(),
                    sim: options.loss.map(Impairment::new),
                    frame: Duration::from_micros(
                        profile.frame_samples as u64 * 1_000_000 / u64::from(SAMPLE_RATE),
                    ),
                    volumes: Volumes::default(),
                })),
                epoch,
            },
            threads: Vec::new(),
            devices: Mutex::new(Devices::default()),
            channels,
            per_ms,
        };

        let (reference_in, reference_out) = rtrb::RingBuffer::new(REFERENCE_RING_MS * per_ms);
        let out = match options.playback {
            Some(playback) => {
                let (playback, out) = pipeline.start_playback(playback)?;
                lock(&pipeline.devices).playback = Some(playback);
                Some(out)
            }
            None => None,
        };
        let input = match options.capture {
            Some(capture) => {
                let (capture, input) = pipeline.start_capture(capture)?;
                lock(&pipeline.devices).capture = Some(capture);
                Some(input)
            }
            None => None,
        };

        let mixer = Mixer {
            inbound: pipeline.input.inbound.clone(),
            epoch,
            control: pipeline.control.clone(),
            out,
            reference: reference_in,
            events: events.clone(),
            profile: options.profile,
            frame_len,
            fill: PLAYBACK_FILL_FRAMES * frame_len,
            stages: options.playback_stages,
            channels,
        };
        let active = mixer.out.is_some();
        pipeline
            .threads
            .push(spawn("vocal-mixer", move || mixer.run())?);
        lock(&pipeline.input.inbound).active = active;

        let talker = Talker {
            control: pipeline.control.clone(),
            input,
            reference: reference_out,
            encoder,
            bitrate_kbps: options.bitrate_kbps,
            sender: client.voice_sender(),
            events,
            profile: options.profile,
            processing: options.processing,
            stages: Some(options.capture_stages),
            frame_samples: profile.frame_samples,
            frame_len,
            flags: if channels == 2 { FLAG_STEREO } else { 0 },
        };
        pipeline
            .threads
            .push(spawn("vocal-talker", move || talker.run())?);
        Ok(pipeline)
    }

    /// Starts `capture`; returns it with the end the talker reads.
    fn start_capture(
        &self,
        mut capture: Box<dyn CaptureBackend>,
    ) -> Result<(Box<dyn CaptureBackend>, rtrb::Consumer<f32>), ClientError> {
        let (producer, consumer) = rtrb::RingBuffer::new(CAPTURE_RING_MS * self.per_ms);
        capture.start(self.channels, producer)?;
        Ok((capture, consumer))
    }

    /// Starts `playback`; returns it with the end the mixer fills.
    fn start_playback(
        &self,
        mut playback: Box<dyn PlaybackBackend>,
    ) -> Result<(Box<dyn PlaybackBackend>, rtrb::Producer<f32>), ClientError> {
        let (producer, consumer) = rtrb::RingBuffer::new(PLAYBACK_RING_MS * self.per_ms);
        playback.start(self.channels, consumer)?;
        Ok((playback, producer))
    }

    /// Where to push received voice.
    pub fn input(&self) -> VoiceInput {
        self.input.clone()
    }

    /// Sends what is left of the input, padded to a frame, with the end-of-talk flag.
    pub fn end_talk(&self) {
        self.control.end_talk.store(true, Ordering::Release);
    }

    /// Takes effect at the next frame. Leaving a mode that was sending ends the talk spurt.
    pub fn set_transmit_mode(&self, mode: TransmitMode) {
        self.control.mode.set(mode);
    }

    /// The push-to-talk key: pressed or released.
    pub fn set_ptt(&self, pressed: bool) {
        self.control.ptt.store(pressed, Ordering::Release);
    }

    /// Plays a sound for this user only: mono samples at 48 kHz, mixed after the voices.
    /// Never sent; nothing happens without a playback device.
    pub fn play(&self, samples: Arc<[f32]>, gain: f32) {
        lock(&self.control.sounds).push((samples, gain));
    }

    /// The channel's bitrate changed (`0`: the profile's own). Takes effect at the next frame.
    pub fn set_bitrate(&self, kbps: u32) {
        self.control.bitrate_kbps.store(kbps, Ordering::Release);
    }

    /// Takes effect within a few milliseconds. Turning processing off removes its delay.
    pub fn set_processing(&self, settings: ProcessingSettings) {
        *lock(&self.control.processing) = Some(settings);
    }

    /// Local volume of a user, on this client only: `0.0` mutes, `1.0` is unchanged, at most
    /// [`crate::MAX_USER_VOLUME`]. Kept across reconnections.
    pub fn set_user_volume(&self, user_id: u64, gain: f32) {
        lock(&self.input.inbound).volumes.set(user_id, gain);
    }

    /// Replaces the devices during a call: the new ones start before the old ones stop, and
    /// the connection and the session are untouched. On error the old devices keep running.
    pub fn switch_devices(
        &self,
        capture: Box<dyn CaptureBackend>,
        playback: Box<dyn PlaybackBackend>,
    ) -> Result<(), ClientError> {
        let (mut playback, out) = self.start_playback(playback)?;
        let (capture, input) = match self.start_capture(capture) {
            Ok(started) => started,
            Err(error) => {
                playback.stop();
                return Err(error);
            }
        };
        *lock(&self.control.new_output) = Some(out);
        *lock(&self.control.new_input) = Some(input);
        lock(&self.input.inbound).active = true;
        let (old_capture, old_playback) = {
            let mut devices = lock(&self.devices);
            (
                devices.capture.replace(capture),
                devices.playback.replace(playback),
            )
        };
        if let Some(mut old) = old_capture {
            old.stop();
        }
        if let Some(mut old) = old_playback {
            old.stop();
        }
        Ok(())
    }

    pub fn stop(self) {}
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        let mut devices = lock(&self.devices);
        if let Some(capture) = devices.capture.as_mut() {
            capture.stop();
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        if let Some(playback) = devices.playback.as_mut() {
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

/// The last frames not sent while voice activity is closed. Allocates only when created.
struct Preroll {
    frames: Vec<Vec<f32>>,
    /// Oldest frame, and how many there are.
    start: usize,
    len: usize,
}

impl Preroll {
    fn new(frame_samples: usize, frame_len: usize) -> Self {
        let samples = PREROLL_MS * SAMPLE_RATE as usize / 1000;
        Self {
            frames: vec![vec![0.0; frame_len]; samples.div_ceil(frame_samples.max(1))],
            start: 0,
            len: 0,
        }
    }

    /// Keeps `frame`, in place of the oldest one when full.
    fn push(&mut self, frame: &[f32]) {
        let count = self.frames.len();
        self.frames[(self.start + self.len) % count].copy_from_slice(frame);
        if self.len < count {
            self.len += 1;
        } else {
            self.start = (self.start + 1) % count;
        }
    }

    /// Takes the oldest frame.
    fn pop(&mut self) -> Option<&[f32]> {
        if self.len == 0 {
            return None;
        }
        let at = self.start;
        self.start = (self.start + 1) % self.frames.len();
        self.len -= 1;
        Some(&self.frames[at])
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

/// Processes captured frames, decides whether to send them, encodes and sends them.
struct Talker {
    control: Arc<Control>,
    input: Option<rtrb::Consumer<f32>>,
    /// What the mixer played, for echo cancellation.
    reference: rtrb::Consumer<f32>,
    encoder: Encoder,
    bitrate_kbps: u32,
    sender: VoiceSender,
    events: Events,
    profile: AudioProfile,
    processing: ProcessingSettings,
    /// Moved into the processor when it is created.
    stages: Option<StageChain>,
    frame_samples: usize,
    frame_len: usize,
    flags: u8,
}

impl Talker {
    fn run(mut self) {
        let mut pcm = vec![0.0f32; self.frame_len];
        let mut played = vec![0.0f32; self.frame_len];
        let mut packet = Vec::with_capacity(vocal_protocol::MAX_VOICE_PAYLOAD);
        let mut header = VoiceHeader {
            flags: self.flags,
            seq: 0,
            timestamp: 0,
        };
        // Created on this thread, at the first frame: it is not `Send`.
        let mut processor: Option<Processor> = None;
        let mut talking = false;
        let mut preroll = Preroll::new(self.frame_samples, self.frame_len);
        let mut reported = None;
        while !self.control.stop.load(Ordering::Acquire) {
            if let Ok(mut slot) = self.control.new_input.try_lock()
                && let Some(input) = slot.take()
            {
                self.input = Some(input);
            }
            if let Ok(mut slot) = self.control.processing.try_lock()
                && let Some(settings) = slot.take()
            {
                self.processing = settings;
                if let Some(processor) = processor.as_mut() {
                    processor.set_settings(settings);
                }
            }
            let kbps = self.control.bitrate_kbps.load(Ordering::Acquire);
            if kbps != self.bitrate_kbps {
                self.bitrate_kbps = kbps;
                // On error the encoder keeps its bitrate.
                let _ = self.encoder.set_bitrate(kbps);
            }
            while self
                .input
                .as_ref()
                .is_some_and(|i| i.slots() >= self.frame_len)
            {
                self.fill(&mut pcm);
                let played = self.played(&mut played);
                let processor = processor.get_or_insert_with(|| {
                    Processor::with_stages(
                        self.profile,
                        self.processing,
                        self.stages.take().unwrap_or_default(),
                    )
                });
                let activity = processor.process(&mut pcm, played);
                let mode = self.control.mode.get();
                let open = mode.open(self.control.ptt.load(Ordering::Acquire), activity.speaking);
                self.report(&mut reported, activity.speaking, open, activity.level_db);
                if open {
                    if !talking {
                        while let Some(frame) = preroll.pop() {
                            self.send(&mut header, frame, &mut packet, 0);
                        }
                    }
                    self.send(&mut header, &pcm, &mut packet, 0);
                    talking = true;
                } else if talking {
                    self.send(&mut header, &pcm, &mut packet, FLAG_END_OF_TALK);
                    talking = false;
                } else if mode == TransmitMode::VoiceActivity {
                    preroll.push(&pcm);
                }
                if mode != TransmitMode::VoiceActivity {
                    // Never send what was said before the key was pressed.
                    preroll.clear();
                }
            }
            if self.control.end_talk.swap(false, Ordering::AcqRel) && talking {
                self.fill(&mut pcm);
                self.send(&mut header, &pcm, &mut packet, FLAG_END_OF_TALK);
                talking = false;
            }
            std::thread::sleep(POLL);
        }
    }

    /// Up to one frame from the input, padded with silence.
    fn fill(&mut self, pcm: &mut [f32]) {
        let Some(input) = self.input.as_mut() else {
            pcm.fill(0.0);
            return;
        };
        for sample in pcm.iter_mut() {
            *sample = input.pop().unwrap_or(0.0);
        }
    }

    /// One frame of what was played, or nothing when the mixer has not played one.
    fn played<'a>(&mut self, buf: &'a mut [f32]) -> &'a [f32] {
        let len = buf.len();
        // Keep up with the mixer: skip audio older than two frames.
        while self.reference.slots() > 2 * len {
            for _ in 0..len {
                let _ = self.reference.pop();
            }
        }
        if self.reference.slots() < len {
            return &[];
        }
        for sample in buf.iter_mut() {
            *sample = self.reference.pop().unwrap_or(0.0);
        }
        buf
    }

    /// [`ClientEvent::LocalActivity`]: on each change, otherwise every 50 ms.
    fn report(
        &self,
        reported: &mut Option<(Instant, bool, bool)>,
        speaking: bool,
        sending: bool,
        level_db: f32,
    ) {
        let now = Instant::now();
        let due = match *reported {
            Some((at, spoke, sent)) => {
                (spoke, sent) != (speaking, sending) || now - at >= ACTIVITY_INTERVAL
            }
            None => true,
        };
        if due {
            *reported = Some((now, speaking, sending));
            self.events.emit(ClientEvent::LocalActivity {
                speaking,
                sending,
                level_db,
            });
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
    /// Local volume of its user.
    gain: f32,
    /// Speaking state reported with [`ClientEvent::Speaking`], and when its last packet came.
    speaking: bool,
    last_packet: Duration,
}

/// Reads the jitter buffers at the playback pace, decodes and mixes.
struct Mixer {
    inbound: Arc<Mutex<Inbound>>,
    epoch: Instant,
    control: Arc<Control>,
    out: Option<rtrb::Producer<f32>>,
    reference: rtrb::Producer<f32>,
    events: Events,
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
        let mut sounds = SoundMix::default();
        while !self.control.stop.load(Ordering::Acquire) {
            if let Ok(mut slot) = self.control.new_output.try_lock()
                && let Some(out) = slot.take()
            {
                self.out = Some(out);
            }
            if let Ok(mut started) = self.control.sounds.try_lock() {
                for (samples, gain) in started.drain(..) {
                    if self.out.is_some() {
                        sounds.play(samples, gain);
                    }
                }
            }
            let now = self.epoch.elapsed();
            {
                let mut inbound = lock(&self.inbound);
                for id in std::mem::take(&mut inbound.forgotten) {
                    if let Some(speaker) = speakers.remove(&id) {
                        self.stopped(id, &speaker);
                    }
                }
                let mut i = 0;
                while i < inbound.queue.len() {
                    if inbound.queue[i].due <= now {
                        due.push(inbound.queue.swap_remove(i));
                    } else {
                        i += 1;
                    }
                }
                for (id, speaker) in speakers.iter_mut() {
                    speaker.gain = inbound.volumes.gain(*id);
                }
                // New speakers below get their gain here too.
                for p in &due {
                    if !speakers.contains_key(&p.speaker)
                        && let Ok(decoder) = Decoder::new(profile.channels)
                    {
                        speakers.insert(
                            p.speaker,
                            Speaker {
                                jitter: JitterBuffer::new(
                                    u32::try_from(profile.frame_samples).unwrap_or(u32::MAX),
                                ),
                                decoder,
                                silent: Duration::ZERO,
                                gain: inbound.volumes.gain(p.speaker),
                                speaking: false,
                                last_packet: now,
                            },
                        );
                    }
                }
            }
            due.sort_by_key(|p: &Pending| p.due);
            for p in due.drain(..) {
                let Some(speaker) = speakers.get_mut(&p.speaker) else {
                    continue;
                };
                let end = p.packet.end_of_talk;
                speaker.jitter.push(p.packet, p.due);
                speaker.last_packet = now;
                if end {
                    if speaker.speaking {
                        speaker.speaking = false;
                        self.speaking(p.speaker, false);
                    }
                } else if !speaker.speaking {
                    speaker.speaking = true;
                    self.speaking(p.speaker, true);
                }
            }
            for (id, speaker) in speakers.iter_mut() {
                if speaker.speaking && now.saturating_sub(speaker.last_packet) >= SPEAKING_TIMEOUT {
                    speaker.speaking = false;
                    self.speaking(*id, false);
                }
            }

            if let Some(out) = self.out.as_mut() {
                while out.buffer().capacity() - out.slots() < self.fill {
                    mix.fill(0.0);
                    for speaker in speakers.values_mut() {
                        if speaker.render(&mut decoded) {
                            speaker.silent = Duration::ZERO;
                            if speaker.gain > 0.0 {
                                for (m, d) in mix.iter_mut().zip(&decoded) {
                                    *m += d * speaker.gain;
                                }
                            }
                        } else {
                            speaker.silent += frame_duration;
                        }
                    }
                    self.stages.process(&mut mix, self.channels);
                    for sample in mix.iter_mut() {
                        // Hard limit: the sum of several voices stays within [-1, 1].
                        *sample = sample.clamp(-1.0, 1.0);
                    }
                    // Before the echo reference: the microphone may hear them too.
                    sounds.add_to(&mut mix, self.channels);
                    let mut full = false;
                    for sample in &mix {
                        if out.push(*sample).is_err() {
                            full = true;
                            break;
                        }
                    }
                    // Echo cancellation hears what was played; dropped when nobody reads it.
                    if self.reference.slots() >= mix.len() {
                        for sample in &mix {
                            let _ = self.reference.push(*sample);
                        }
                    }
                    if full {
                        break;
                    }
                }
            }
            let events = &self.events;
            speakers.retain(|id, s| {
                let keep = s.silent < SPEAKER_IDLE;
                if !keep && s.speaking {
                    events.emit(ClientEvent::Speaking {
                        session_id: *id,
                        active: false,
                    });
                }
                keep
            });
            std::thread::sleep(POLL);
        }
    }

    fn speaking(&self, session_id: u32, active: bool) {
        self.events
            .emit(ClientEvent::Speaking { session_id, active });
    }

    fn stopped(&self, session_id: u32, speaker: &Speaker) {
        if speaker.speaking {
            self.speaking(session_id, false);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preroll_keeps_the_last_30_ms_in_order() {
        for (frame, count) in [(240, 6), (480, 3), (960, 2)] {
            let mut preroll = Preroll::new(frame, frame);
            for i in 0..10 {
                preroll.push(&vec![i as f32; frame]);
            }
            for i in 10 - count..10 {
                assert_eq!(preroll.pop().map(|f| f[0]), Some(i as f32), "{frame}");
            }
            assert!(preroll.pop().is_none());
            preroll.push(&vec![1.0; frame]);
            preroll.clear();
            assert!(preroll.pop().is_none());
        }
    }

    /// A mixer without speakers or client, with the end the device reads and the reference.
    fn quiet_mixer(control: &Arc<Control>) -> (Mixer, rtrb::Consumer<f32>, rtrb::Consumer<f32>) {
        let profile = settings(AudioProfile::Voice);
        let (out, played) = rtrb::RingBuffer::new(48_000);
        let (reference_in, reference) = rtrb::RingBuffer::new(48_000);
        let (events, _) = tokio::sync::mpsc::channel(1);
        let mixer = Mixer {
            inbound: Arc::new(Mutex::new(Inbound {
                active: true,
                queue: Vec::new(),
                forgotten: Vec::new(),
                sim: None,
                frame: Duration::from_millis(10),
                volumes: Volumes::default(),
            })),
            epoch: Instant::now(),
            control: control.clone(),
            out: Some(out),
            reference: reference_in,
            events: Events(events.downgrade()),
            profile: AudioProfile::Voice,
            frame_len: profile.frame_samples,
            fill: 24_000,
            stages: StageChain::default(),
            channels: 1,
        };
        (mixer, played, reference)
    }

    #[test]
    fn sound_is_in_the_echo_reference() {
        let control = Arc::new(Control {
            stop: AtomicBool::new(false),
            end_talk: AtomicBool::new(false),
            mode: SharedMode::new(TransmitMode::Continuous),
            ptt: AtomicBool::new(false),
            bitrate_kbps: AtomicU32::new(0),
            processing: Mutex::new(None),
            new_input: Mutex::new(None),
            new_output: Mutex::new(None),
            // Together they pass the full scale.
            sounds: Mutex::new(vec![
                (Arc::from(vec![0.8f32; 4800]), 1.0),
                (Arc::from(vec![0.6f32; 2400]), 1.0),
            ]),
        });
        let (mixer, mut played, mut reference) = quiet_mixer(&control);
        let thread = std::thread::spawn(move || mixer.run());
        let deadline = Instant::now() + Duration::from_secs(10);
        while played.slots() < 24_000 {
            assert!(Instant::now() < deadline, "nothing played");
            std::thread::sleep(POLL);
        }
        control.stop.store(true, Ordering::Release);
        thread.join().unwrap();
        let heard: Vec<f32> = std::iter::from_fn(|| played.pop().ok()).collect();
        let referenced: Vec<f32> = std::iter::from_fn(|| reference.pop().ok()).collect();
        assert_eq!(heard, referenced);
        assert_eq!(heard[0], 1.0, "kept within the full scale");
        assert_eq!((heard[3000], heard[6000]), (0.8, 0.0));
    }
}
