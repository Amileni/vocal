# Audio

48 kHz everywhere, `f32` internally. Resample if the device imposes another rate.

## Profiles (set per channel)

| Profile | Channels | Bitrate | Frame | Opus application | FEC | DRED |
| --- | --- | --- | --- | --- | --- | --- |
| `Voice` (default) | 1 | 96 kb/s | 10 ms | VOIP | no | no |
| `LowLatency` | 1 | 96 kb/s | 5 ms | RESTRICTED_LOWDELAY | no | no |
| `Eco` | 1 | 32 kb/s | 20 ms | VOIP | yes, 5 % loss | no |
| `Music` | 2 | 192 kb/s | 20 ms | AUDIO | no | no |
| `Lossy` | 1 | 48 kb/s | 20 ms | VOIP | yes, 20 % loss | later phase |

A channel may set its own bitrate (`Channel.bitrate_kbps`, 16 to 384 kb/s; `0` = the value of
the table); the rest of the profile is unchanged. A change applies during calls.

VBR, complexity 10. Maximum packet payload: 1000 bytes (datagram limit); so at most
384 kb/s with 20 ms frames.

## Interfaces (`crates/audio`)

```rust
pub trait CaptureBackend: Send {
    fn start(&mut self, channels: u16, sink: rtrb::Producer<f32>) -> Result<(), AudioError>;
    fn stop(&mut self);
}
pub trait PlaybackBackend: Send {
    fn start(&mut self, channels: u16, source: rtrb::Consumer<f32>) -> Result<(), AudioError>;
    fn stop(&mut self);
}
```

Backends: `FileCapture` / `FileSink` (WAV, for tests and CI); `Wasapi*` and `Cpal*` under
`cfg(windows)`.

## Windows

- Default mode: shared WASAPI with `IAudioClient3`, at the smallest period the driver
  accepts, thread registered with MMCSS ("Pro Audio").
- Automatic fallback to `cpal` if opening fails, with the reason in the log.
- Exclusive mode: option, off by default.
- Device unplugged or changed: reopen without restarting the application.

## Jitter buffer (one per sender)

- Initial target 20 ms, minimum one frame, maximum 120 ms.
- Adaptive target: 95th percentile of arrival jitter over 2 s, plus one frame.
- Duplicate or late packet: ignored. Above the maximum: drop the oldest.
- Gap: use the next packet's FEC if it is there, otherwise Opus concealment, at most 100 ms,
  then silence.
- After the "end of talk spurt" flag: silence, without concealment.
- Sequence and timestamp wrap without error.

## Processing (phase 2)

Noise suppression (`nnnoiseless`), automatic gain, echo cancellation: each can be turned off,
all are disabled by a single button and always disabled in the `Music` profile. Voice activity
detection with adjustable threshold and 200 ms hold; when it opens, the 30 ms before are sent too, so
that the start of a word is not cut. Push-to-talk with a global shortcut (Settings, Shortcuts).

Order on the capture side, on 10 ms mono blocks: echo cancellation (`aec3`, with what the
speakers played as reference), noise suppression, automatic gain (towards −18 dBFS, at most
+20 dB, adapting only during voice activity), then custom `AudioStage`s; voice activity is
measured before the gain. The gain moves at most 6 dB/s up and 10 dB/s down, and a limiter keeps peaks under
−1 dBFS. Echo cancellation is off by default: it is for loudspeakers, and with a headset it
removes parts of the voice while someone else talks. Noise suppression adds 10 ms and echo
cancellation about 9 ms; while either is on, 5 ms frames also wait 5 ms to fill a block. With
both off, the rest adds no delay. The playback side runs its own stage chain on the mix before
the limiter.

## Notification sounds (phase 3.5)

Ten short sounds computed at start: mono, 48 kHz, 600 ms at most, peak 0.5 before the volume
(the square of the slider). Only the user hears them; they are never sent.

- During a call the pipeline adds them to the mix after the voices, then clamps, before the
  echo reference, so that loudspeakers do not send them back.
- Outside a call they open the chosen output device in shared mode, even when exclusive mode
  is chosen, and keep it 2 s. It is released before a call opens the device in exclusive mode.
- Someone joining or leaving the user's channel: the same sound at most once in 300 ms, none
  from a full state, while reconnecting, or while deafened.
- The user's own actions make their sound where they are carried out, so that rejoining and
  muting again after a reconnection is silent. Deafening makes one sound, not two.
- A mention: when it arrives, also in the channel being read; none with "Notify on: Nothing",
  nor while catching up. A lost connection: once, until it is back.
- No output device: no sound, no error.
