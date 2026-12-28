//! Notification sounds: which one an event makes, what they are, and where they play.
//!
//! They are short notes computed at start ([`render`]). During a call they are mixed into it
//! by the pipeline; otherwise a thread opens the output device in shared mode and keeps it
//! [`KEEP_OPEN`] after the last sound, so that a series is not late.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use vocal_audio::PlaybackBackend;
use vocal_client_core::SoundMix;

use crate::commands::UiEvent;

const SAMPLE_RATE: usize = 48_000;
/// Loudest sample of a rendered sound, before the volume.
const PEAK: f32 = 0.5;
/// How long the output device stays open after the last sound.
const KEEP_OPEN: Duration = Duration::from_secs(2);
/// The same sound about others plays once in this time.
const BURST: Duration = Duration::from_millis(300);
/// How often the device's buffer is filled, and how much is kept in it.
const TICK: Duration = Duration::from_millis(10);
const FILL: usize = SAMPLE_RATE / 20;
/// Silence between the two sounds of a switch played from the settings.
const PREVIEW_GAP: usize = SAMPLE_RATE / 4;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sound {
    PeerJoined,
    PeerLeft,
    SelfJoined,
    SelfLeft,
    Muted,
    Unmuted,
    Deafened,
    Undeafened,
    Mention,
    ConnectionLost,
}

impl Sound {
    pub const ALL: [Sound; 10] = [
        Sound::PeerJoined,
        Sound::PeerLeft,
        Sound::SelfJoined,
        Sound::SelfLeft,
        Sound::Muted,
        Sound::Unmuted,
        Sound::Deafened,
        Sound::Undeafened,
        Sound::Mention,
        Sound::ConnectionLost,
    ];

    fn cue(self) -> Cue {
        match self {
            Sound::PeerJoined => Cue::PeerJoined,
            Sound::PeerLeft => Cue::PeerLeft,
            Sound::SelfJoined | Sound::SelfLeft => Cue::OwnChannel,
            Sound::Muted | Sound::Unmuted => Cue::Mute,
            Sound::Deafened | Sound::Undeafened => Cue::Deafen,
            Sound::Mention => Cue::Mention,
            Sound::ConnectionLost => Cue::ConnectionLost,
        }
    }
}

/// One line of the settings: a switch, for one sound or a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Cue {
    PeerJoined,
    PeerLeft,
    OwnChannel,
    Mute,
    Deafen,
    Mention,
    ConnectionLost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SoundSettings {
    /// 0 to 100.
    pub volume: u8,
    pub peer_joined: bool,
    pub peer_left: bool,
    pub own_channel: bool,
    pub mute: bool,
    pub deafen: bool,
    pub mention: bool,
    pub connection_lost: bool,
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self {
            volume: 70,
            peer_joined: true,
            peer_left: true,
            own_channel: true,
            mute: true,
            deafen: false,
            mention: true,
            connection_lost: true,
        }
    }
}

impl SoundSettings {
    fn plays(&self, cue: Cue) -> bool {
        match cue {
            Cue::PeerJoined => self.peer_joined,
            Cue::PeerLeft => self.peer_left,
            Cue::OwnChannel => self.own_channel,
            Cue::Mute => self.mute,
            Cue::Deafen => self.deafen,
            Cue::Mention => self.mention,
            Cue::ConnectionLost => self.connection_lost,
        }
    }

    /// The square: half of the slider sounds about half as loud.
    fn gain(&self) -> f32 {
        (f32::from(self.volume.min(100)) / 100.0).powi(2)
    }
}

/// A note: its pitch in Hz, when it starts and how long it rings, in milliseconds.
struct Note(f32, usize, usize);

fn notes(sound: Sound) -> &'static [Note] {
    match sound {
        // Others: two notes, up when they come and down when they go.
        Sound::PeerJoined => &[Note(659.3, 0, 220), Note(880.0, 90, 330)],
        Sound::PeerLeft => &[Note(880.0, 0, 220), Note(659.3, 90, 330)],
        // Oneself: the same idea with three notes.
        Sound::SelfJoined => &[
            Note(523.3, 0, 220),
            Note(659.3, 80, 220),
            Note(784.0, 160, 400),
        ],
        Sound::SelfLeft => &[
            Note(784.0, 0, 220),
            Note(659.3, 80, 220),
            Note(523.3, 160, 400),
        ],
        // The microphone: short and low.
        Sound::Muted => &[Note(440.0, 0, 110), Note(329.6, 60, 150)],
        Sound::Unmuted => &[Note(329.6, 0, 110), Note(440.0, 60, 150)],
        // Everything: lower still.
        Sound::Deafened => &[Note(329.6, 0, 130), Note(220.0, 80, 220)],
        Sound::Undeafened => &[Note(220.0, 0, 130), Note(329.6, 80, 220)],
        // Two high chimes.
        Sound::Mention => &[Note(1174.7, 0, 200), Note(1568.0, 110, 450)],
        // Slow, falling.
        Sound::ConnectionLost => &[
            Note(440.0, 0, 260),
            Note(349.2, 150, 260),
            Note(277.2, 300, 300),
        ],
    }
}

/// The samples of a sound: mono, 48 kHz, 600 ms at most.
pub fn render(sound: Sound) -> Arc<[f32]> {
    let at = |ms: usize| ms * SAMPLE_RATE / 1000;
    let notes = notes(sound);
    let length = notes.iter().map(|n| at(n.1 + n.2)).max().unwrap_or(0);
    let mut out = vec![0.0f32; length];
    for Note(pitch, start, ring) in notes {
        let ring = at(*ring);
        for (i, sample) in out.iter_mut().skip(at(*start)).take(ring).enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let (t, left) = (
                i as f32 / SAMPLE_RATE as f32,
                (ring - i) as f32 / SAMPLE_RATE as f32,
            );
            // A bell: a fast start, harmonics that die sooner than the note, no click at the end.
            let edge = (t / 0.004).min(1.0) * (left / 0.03).min(1.0);
            let wave = |harmonic: f32, level: f32, decay: f32| {
                level * (-t * decay).exp() * (TAU * pitch * harmonic * t).sin()
            };
            *sample += edge * (wave(1.0, 1.0, 9.0) + wave(2.0, 0.3, 16.0) + wave(3.0, 0.12, 28.0));
        }
    }
    let loudest = out.iter().fold(f32::EPSILON, |max, s| max.max(s.abs()));
    out.iter().map(|s| s * PEAK / loudest).collect()
}

/// Decides which sound an event makes. The user's own actions make theirs where they are
/// carried out, not here: joining and muting again after a reconnection is silent.
#[derive(Debug, Default)]
struct Rules {
    /// The own session; `None` while the connection is lost.
    me: Option<u32>,
    /// The voice channel of each session, 0 for none.
    channels: HashMap<u32, u64>,
    /// The user's own `(muted, deafened)`.
    voice: (bool, bool),
    lost: bool,
    /// When a sound about others last played.
    last: HashMap<Sound, Instant>,
}

impl Rules {
    fn my_channel(&self) -> Option<u64> {
        let channel = *self.channels.get(&self.me?)?;
        (channel != 0).then_some(channel)
    }

    fn on_event(&mut self, event: &UiEvent, now: Instant) -> Option<Sound> {
        match event {
            UiEvent::State {
                session_id,
                members,
                ..
            } => {
                // While reconnecting it is the old session, or none.
                if !self.lost {
                    self.me = *session_id;
                }
                self.channels = members
                    .iter()
                    .map(|m| (m.session_id, m.channel_id))
                    .collect();
                None
            }
            UiEvent::Member { member } => {
                let id = member.session_id;
                let before = if member.connected {
                    self.channels.insert(id, member.channel_id)
                } else {
                    self.channels.remove(&id)
                }
                .unwrap_or(0);
                let after = if member.connected {
                    member.channel_id
                } else {
                    0
                };
                let mine = self.my_channel()?;
                if self.me == Some(id) || before == after || self.voice.1 {
                    return None;
                }
                let sound = if after == mine {
                    Sound::PeerJoined
                } else if before == mine {
                    Sound::PeerLeft
                } else {
                    return None;
                };
                let last = self.last.get(&sound);
                if last.is_some_and(|last| now.saturating_duration_since(*last) < BURST) {
                    return None;
                }
                self.last.insert(sound, now);
                Some(sound)
            }
            UiEvent::Reconnecting => {
                self.me = None;
                (!std::mem::replace(&mut self.lost, true)).then_some(Sound::ConnectionLost)
            }
            UiEvent::Reconnected { session_id } => {
                self.lost = false;
                self.me = *session_id;
                None
            }
            UiEvent::Disconnected { .. } => {
                let lost = std::mem::take(self).lost;
                (!lost).then_some(Sound::ConnectionLost)
            }
            UiEvent::Kicked { .. } => Some(Sound::SelfLeft),
            _ => None,
        }
    }

    /// The user's own mute and deafen: deafening also mutes, and makes one sound.
    fn on_voice_state(&mut self, muted: bool, deafened: bool) -> Option<Sound> {
        let (was_muted, was_deafened) = std::mem::replace(&mut self.voice, (muted, deafened));
        match (deafened != was_deafened, muted != was_muted) {
            (true, _) if deafened => Some(Sound::Deafened),
            (true, _) => Some(Sound::Undeafened),
            (false, true) if muted => Some(Sound::Muted),
            (false, true) => Some(Sound::Unmuted),
            (false, false) => None,
        }
    }
}

/// Where sounds go, given by the application.
pub(crate) struct Output {
    /// Plays into the current call; `false` outside a call.
    pub call: Box<dyn Fn(Arc<[f32]>, f32) -> bool + Send>,
    /// The chosen output device, in shared mode.
    pub device: Box<dyn Fn() -> Option<Box<dyn PlaybackBackend>> + Send>,
}

/// Sounds to play one after the other, with their gain.
struct Order(Vec<Sound>, f32);

pub(crate) struct Sounds {
    settings: Box<dyn Fn() -> SoundSettings + Send + Sync>,
    rules: Mutex<Rules>,
    orders: Mutex<Sender<Order>>,
    device: Arc<Mutex<Slot>>,
}

/// The device outside a call, and how many calls are opening it for themselves.
#[derive(Default)]
struct Slot {
    device: Option<Device>,
    kept_closed: usize,
}

/// While it exists, sounds do not open the device.
pub(crate) struct KeptClosed(Arc<Mutex<Slot>>);

impl Drop for KeptClosed {
    fn drop(&mut self) {
        lock(&self.0).kept_closed -= 1;
    }
}

impl Sounds {
    /// Starts the thread that plays; it ends with the last clone of the result.
    pub fn new(
        settings: impl Fn() -> SoundSettings + Send + Sync + 'static,
        output: Output,
    ) -> Self {
        let (orders, received) = channel();
        let device = Arc::new(Mutex::new(Slot::default()));
        let shared = device.clone();
        let started = std::thread::Builder::new()
            .name("vocal-sounds".to_owned())
            .spawn(move || run(&received, &output, &shared));
        if let Err(error) = started {
            tracing::warn!(%error, "no notification sounds");
        }
        Self {
            settings: Box::new(settings),
            rules: Mutex::default(),
            orders: Mutex::new(orders),
            device,
        }
    }

    /// Follows an event on its way to the interface. Never blocks.
    pub fn on_event(&self, event: &UiEvent) {
        let sound = lock(&self.rules).on_event(event, Instant::now());
        self.play_if(sound);
    }

    pub fn on_voice_state(&self, muted: bool, deafened: bool) {
        let sound = lock(&self.rules).on_voice_state(muted, deafened);
        self.play_if(sound);
    }

    /// Forgets the connection (signed out, or about to sign in).
    pub fn reset(&self) {
        *lock(&self.rules) = Rules::default();
    }

    /// Plays a sound if its switch is on.
    pub fn play(&self, sound: Sound) {
        self.play_if(Some(sound));
    }

    fn play_if(&self, sound: Option<Sound>) {
        let Some(sound) = sound else { return };
        let settings = (self.settings)();
        if settings.plays(sound.cue()) {
            self.order(&[sound], &settings);
        }
    }

    /// Plays the sounds of a switch, even when it is off.
    pub fn preview(&self, cue: Cue) {
        let sounds: &[Sound] = match cue {
            Cue::PeerJoined => &[Sound::PeerJoined],
            Cue::PeerLeft => &[Sound::PeerLeft],
            Cue::OwnChannel => &[Sound::SelfJoined, Sound::SelfLeft],
            Cue::Mute => &[Sound::Muted, Sound::Unmuted],
            Cue::Deafen => &[Sound::Deafened, Sound::Undeafened],
            Cue::Mention => &[Sound::Mention],
            Cue::ConnectionLost => &[Sound::ConnectionLost],
        };
        self.order(sounds, &(self.settings)());
    }

    fn order(&self, sounds: &[Sound], settings: &SoundSettings) {
        if settings.volume > 0 {
            let _ = lock(&self.orders).send(Order(sounds.to_vec(), settings.gain()));
        }
    }

    /// Closes the output device now: it was changed.
    pub fn release(&self) {
        lock(&self.device).device.take();
    }

    /// Closes the output device until the result is dropped: a call opens it in exclusive mode.
    /// A sound that comes meanwhile is lost, unless the call already plays it.
    #[must_use]
    pub fn keep_closed(&self) -> KeptClosed {
        let mut slot = lock(&self.device);
        slot.device.take();
        slot.kept_closed += 1;
        KeptClosed(self.device.clone())
    }
}

/// The output device outside a call.
struct Device {
    backend: Box<dyn PlaybackBackend>,
    out: rtrb::Producer<f32>,
    mix: SoundMix,
    /// When it last had something to play.
    used: Instant,
}

impl Device {
    fn open(output: &Output) -> Option<Self> {
        let mut backend = (output.device)()?;
        let (out, source) = rtrb::RingBuffer::new(FILL);
        if let Err(error) = backend.start(1, source) {
            tracing::debug!(%error, "no device for the notification sounds");
            return None;
        }
        Some(Self {
            backend,
            out,
            mix: SoundMix::default(),
            used: Instant::now(),
        })
    }

    fn fill(&mut self) {
        if self.mix.is_empty() {
            return;
        }
        self.used = Instant::now();
        let mut next = vec![0.0; self.out.slots()];
        self.mix.add_to(&mut next, 1);
        for sample in next {
            let _ = self.out.push(sample);
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.backend.stop();
    }
}

fn run(orders: &Receiver<Order>, output: &Output, device: &Mutex<Slot>) {
    let rendered: HashMap<Sound, Arc<[f32]>> =
        Sound::ALL.into_iter().map(|s| (s, render(s))).collect();
    let samples = |sounds: &[Sound]| -> Arc<[f32]> {
        match sounds {
            [sound] => rendered[sound].clone(),
            sounds => sounds
                .iter()
                .flat_map(|s| rendered[s].iter().copied().chain([0.0; PREVIEW_GAP]))
                .collect(),
        }
    };
    loop {
        let open = lock(device).device.is_some();
        let order = if open {
            match orders.recv_timeout(TICK) {
                Ok(order) => Some(order),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match orders.recv() {
                Ok(order) => Some(order),
                Err(_) => return,
            }
        };
        let to_device = order.and_then(|Order(sounds, gain)| {
            let samples = samples(&sounds);
            (!(output.call)(samples.clone(), gain)).then_some((samples, gain))
        });
        let mut slot = lock(device);
        if let Some((samples, gain)) = to_device {
            if slot.device.is_none() && slot.kept_closed == 0 {
                slot.device = Device::open(output);
            }
            if let Some(device) = slot.device.as_mut() {
                device.mix.play(samples, gain);
            }
        }
        if let Some(open) = slot.device.as_mut() {
            open.fill();
            if open.used.elapsed() > KEEP_OPEN {
                slot.device.take();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use vocal_audio::AudioError;

    use super::*;
    use crate::commands::MemberView;

    const ME: u32 = 1;

    fn member(session_id: u32, channel_id: u64) -> MemberView {
        MemberView {
            session_id,
            user_id: u64::from(session_id),
            display_name: format!("user{session_id}"),
            channel_id,
            muted: false,
            deafened: false,
            connected: true,
            personal_message: String::new(),
            avatar: String::new(),
        }
    }

    fn moved(session_id: u32, channel_id: u64) -> UiEvent {
        UiEvent::Member {
            member: member(session_id, channel_id),
        }
    }

    fn state(session_id: Option<u32>, members: Vec<MemberView>) -> UiEvent {
        UiEvent::State {
            session_id,
            can_invite: false,
            can_kick: false,
            can_manage_channels: false,
            new_connection: true,
            channels: Vec::new(),
            members,
        }
    }

    /// In channel 4, with user 2.
    fn in_voice() -> Rules {
        let mut rules = Rules::default();
        let event = state(Some(ME), vec![member(ME, 4), member(2, 4)]);
        assert_eq!(rules.on_event(&event, Instant::now()), None);
        rules
    }

    /// Plays `events` far apart.
    fn heard(rules: &mut Rules, events: &[UiEvent]) -> Vec<Sound> {
        let start = Instant::now();
        (0u32..)
            .zip(events)
            .filter_map(|(i, e)| rules.on_event(e, start + BURST * i))
            .collect()
    }

    #[test]
    fn peer_joins_and_leaves_my_channel_only() {
        let mut rules = in_voice();
        let gone = UiEvent::Member {
            member: MemberView {
                connected: false,
                ..member(3, 4)
            },
        };
        let events = [
            moved(3, 0),
            moved(3, 9),
            moved(3, 4),
            // Muted: not a move.
            moved(3, 4),
            gone,
            moved(2, 9),
            moved(2, 0),
        ];
        assert_eq!(
            heard(&mut rules, &events),
            [Sound::PeerJoined, Sound::PeerLeft, Sound::PeerLeft]
        );
    }

    #[test]
    fn my_own_move_is_not_the_others() {
        let mut rules = in_voice();
        // To another channel, out of voice, and back: the others did not move.
        assert_eq!(
            heard(&mut rules, &[moved(ME, 9), moved(ME, 0), moved(ME, 4)]),
            []
        );
        // Outside voice nobody is heard.
        assert_eq!(
            heard(&mut rules, &[moved(ME, 0), moved(3, 4), moved(3, 0)]),
            []
        );
    }

    #[test]
    fn state_after_reconnection_is_silent() {
        let mut rules = in_voice();
        let events = [
            UiEvent::Reconnecting,
            UiEvent::Reconnecting,
            state(None, vec![member(12, 4), member(13, 4)]),
            moved(11, 4),
            moved(14, 4),
            UiEvent::Reconnected {
                session_id: Some(11),
            },
        ];
        assert_eq!(heard(&mut rules, &events), [Sound::ConnectionLost]);
        assert_eq!(heard(&mut rules, &[moved(12, 0)]), [Sound::PeerLeft]);
    }

    #[test]
    fn a_lost_connection_is_said_once() {
        let end = || UiEvent::Disconnected {
            reason: String::new(),
        };
        let mut rules = in_voice();
        assert_eq!(heard(&mut rules, &[end()]), [Sound::ConnectionLost]);
        let mut rules = in_voice();
        assert_eq!(
            heard(&mut rules, &[UiEvent::Reconnecting, end()]),
            [Sound::ConnectionLost]
        );
    }

    #[test]
    fn burst_plays_once() {
        let mut rules = in_voice();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let arrivals: Vec<_> = (0..5)
            .map(|i| rules.on_event(&moved(10 + i, 4), at(u64::from(i) * 70)))
            .collect();
        assert_eq!(arrivals, [Some(Sound::PeerJoined), None, None, None, None]);
        // Another sound is not held back, and later the same one plays again.
        assert_eq!(
            rules.on_event(&moved(10, 0), at(290)),
            Some(Sound::PeerLeft)
        );
        assert_eq!(
            rules.on_event(&moved(20, 4), at(300)),
            Some(Sound::PeerJoined)
        );
    }

    #[test]
    fn deafened_hears_no_one_come_and_go() {
        let mut rules = in_voice();
        assert_eq!(rules.on_voice_state(true, true), Some(Sound::Deafened));
        assert_eq!(
            heard(
                &mut rules,
                &[moved(3, 4), moved(3, 0), UiEvent::Reconnecting]
            ),
            [Sound::ConnectionLost]
        );
        assert_eq!(rules.on_voice_state(true, false), Some(Sound::Undeafened));
    }

    #[test]
    fn mute_and_deafen_make_one_sound() {
        let mut rules = in_voice();
        assert_eq!(rules.on_voice_state(true, false), Some(Sound::Muted));
        assert_eq!(rules.on_voice_state(true, false), None);
        assert_eq!(rules.on_voice_state(false, false), Some(Sound::Unmuted));
        assert_eq!(rules.on_voice_state(true, true), Some(Sound::Deafened));
        assert_eq!(rules.on_voice_state(false, false), Some(Sound::Undeafened));
    }

    #[test]
    fn sounds_are_short_and_in_range() {
        for sound in Sound::ALL {
            let samples = render(sound);
            assert!(samples.len() <= SAMPLE_RATE * 6 / 10, "{sound:?}");
            assert!(samples.len() >= SAMPLE_RATE / 10, "{sound:?}");
            let loudest = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!((loudest - PEAK).abs() < 1e-3, "{sound:?}: {loudest}");
            // No click at either end.
            assert!(samples[0].abs() < 0.01, "{sound:?}");
            assert!(samples[samples.len() - 1].abs() < 0.01, "{sound:?}");
        }
    }

    #[test]
    fn switches_are_on_except_deafen() {
        let settings = SoundSettings::default();
        let off: Vec<_> = Sound::ALL
            .into_iter()
            .filter(|s| !settings.plays(s.cue()))
            .collect();
        assert_eq!(off, [Sound::Deafened, Sound::Undeafened]);
        assert_eq!(settings.volume, 70);
    }

    /// A device that keeps what it is given, or that fails to start.
    struct Fake {
        fails: bool,
        running: Arc<AtomicBool>,
        source: Arc<Mutex<Option<rtrb::Consumer<f32>>>>,
    }

    impl PlaybackBackend for Fake {
        fn start(&mut self, channels: u16, source: rtrb::Consumer<f32>) -> Result<(), AudioError> {
            if self.fails {
                return Err(AudioError::Channels(channels));
            }
            *lock(&self.source) = Some(source);
            self.running.store(true, Ordering::Release);
            Ok(())
        }

        fn stop(&mut self) {
            self.running.store(false, Ordering::Release);
        }
    }

    #[derive(Default)]
    struct Played {
        in_call: Arc<AtomicBool>,
        by_call: Arc<Mutex<Vec<(usize, f32)>>>,
        opened: Arc<AtomicUsize>,
        running: Arc<AtomicBool>,
        source: Arc<Mutex<Option<rtrb::Consumer<f32>>>>,
    }

    impl Played {
        fn sounds(&self, settings: SoundSettings, fails: bool) -> Sounds {
            let (in_call, by_call) = (self.in_call.clone(), self.by_call.clone());
            let (opened, running) = (self.opened.clone(), self.running.clone());
            let source = self.source.clone();
            Sounds::new(
                move || settings,
                Output {
                    call: Box::new(move |samples, gain| {
                        if in_call.load(Ordering::Acquire) {
                            lock(&by_call).push((samples.len(), gain));
                        }
                        in_call.load(Ordering::Acquire)
                    }),
                    device: Box::new(move || {
                        opened.fetch_add(1, Ordering::AcqRel);
                        Some(Box::new(Fake {
                            fails,
                            running: running.clone(),
                            source: source.clone(),
                        }))
                    }),
                },
            )
        }

        fn drained(&self) -> usize {
            lock(&self.source).as_mut().map_or(0, |source| {
                std::iter::from_fn(|| source.pop().ok())
                    .filter(|s| s.abs() > 0.01)
                    .count()
            })
        }
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn outside_a_call_the_device_opens_once_for_a_series() {
        let played = Played::default();
        let sounds = played.sounds(SoundSettings::default(), false);
        sounds.play(Sound::Mention);
        let mut heard = 0;
        until("the whole sound plays", || {
            heard += played.drained();
            heard > SAMPLE_RATE / 10
        });
        sounds.play(Sound::Mention);
        until("the second one too", || played.drained() > 0);
        assert_eq!(played.opened.load(Ordering::Acquire), 1);
        until("closes when quiet", || {
            played.drained();
            !played.running.load(Ordering::Acquire)
        });
        sounds.play(Sound::Mention);
        until("opens again", || played.opened.load(Ordering::Acquire) == 2);
        until("runs", || played.running.load(Ordering::Acquire));
        sounds.release();
        assert!(!played.running.load(Ordering::Acquire), "closed at once");

        // A call is opening the device for itself: a sound must not take it back.
        let kept = sounds.keep_closed();
        sounds.play(Sound::Mention);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(played.opened.load(Ordering::Acquire), 2);
        drop(kept);
        sounds.play(Sound::Mention);
        until("opens after it", || {
            played.opened.load(Ordering::Acquire) == 3
        });
    }

    #[test]
    fn in_a_call_the_sound_goes_through_it() {
        let played = Played::default();
        played.in_call.store(true, Ordering::Release);
        let settings = SoundSettings {
            volume: 50,
            mention: false,
            ..SoundSettings::default()
        };
        let sounds = played.sounds(settings, false);
        sounds.play(Sound::Mention);
        sounds.preview(Cue::Mention);
        sounds.preview(Cue::Deafen);
        until("two previews", || lock(&played.by_call).len() == 2);
        let mention = render(Sound::Mention).len();
        let pair = render(Sound::Deafened).len() + render(Sound::Undeafened).len();
        assert_eq!(
            *lock(&played.by_call),
            [(mention, 0.25), (pair + 2 * PREVIEW_GAP, 0.25)]
        );
        assert_eq!(played.opened.load(Ordering::Acquire), 0);
    }

    #[test]
    fn without_a_device_nothing_blocks() {
        let played = Played::default();
        let sounds = played.sounds(SoundSettings::default(), true);
        sounds.play(Sound::Mention);
        sounds.play(Sound::PeerLeft);
        until("both tried", || played.opened.load(Ordering::Acquire) == 2);
        sounds.release();
    }

    /// Writes the sounds as WAV files, to listen to them:
    /// `VOCAL_SOUNDS_DIR=/tmp cargo test -p vocal-desktop write_the_sounds -- --ignored`.
    #[test]
    #[ignore = "writes files to listen to"]
    fn write_the_sounds() {
        let dir = std::path::PathBuf::from(std::env::var("VOCAL_SOUNDS_DIR").unwrap());
        for sound in Sound::ALL {
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let path = dir.join(format!("{sound:?}.wav"));
            let mut writer = hound::WavWriter::create(path, spec).unwrap();
            let gain = SoundSettings::default().gain();
            for sample in render(sound).iter() {
                #[allow(clippy::cast_possible_truncation)]
                writer
                    .write_sample((sample * gain * f32::from(i16::MAX)) as i16)
                    .unwrap();
            }
            writer.finalize().unwrap();
        }
    }
}
