//! Keeps a callback-driven stream alive: after a fatal error, the stream is closed and opened
//! again on a supervisor thread, with the same ring buffer.
//!
//! The device callbacks own the ring through a [`Lent`], which gives it back to the supervisor
//! when the stream drops them. Errors reach the supervisor through a [`Reporter`], which only
//! does a non-blocking send of fatal errors: it may be called from an audio thread.

use std::fmt::{self, Display};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::AudioError;

/// Longest wait for a closed stream to give its ring back.
const RING_WAIT: Duration = Duration::from_secs(2);
/// Fatal errors that can wait in the queue; one is enough to reopen.
const QUEUE: usize = 4;

/// The ring of a stream, given back to the supervisor when dropped.
pub(crate) struct Lent<R> {
    ring: Option<R>,
    back: SyncSender<R>,
}

impl<R> Lent<R> {
    /// The ring, for the stream callback.
    pub(crate) fn ring(&mut self) -> Option<&mut R> {
        self.ring.as_mut()
    }
}

impl<R> Drop for Lent<R> {
    fn drop(&mut self) {
        if let Some(ring) = self.ring.take() {
            let _ = self.back.try_send(ring);
        }
    }
}

enum Event<E> {
    /// A fatal error of the stream opened as `generation`.
    Error(u64, E),
    Stop,
}

/// Sends the fatal errors of one stream to its supervisor. No allocation, no blocking.
pub(crate) struct Reporter<E> {
    generation: u64,
    fatal: fn(&E) -> bool,
    events: SyncSender<Event<E>>,
}

impl<E> Reporter<E> {
    /// Reports `error`; errors that are not fatal are ignored.
    pub(crate) fn report(&self, error: E) {
        if (self.fatal)(&error) {
            let _ = self.events.try_send(Event::Error(self.generation, error));
        }
    }
}

/// Opens the stream for the supervisor.
pub(crate) trait Opener: Send + 'static {
    /// What the stream reads or writes; it survives reopening.
    type Ring: Send + 'static;
    /// The open stream; dropping it closes the stream and its callbacks.
    type Stream;
    /// What the stream reports.
    type Error: Display + Send + 'static;

    /// Opens the stream with `ring` and `reporter`. `reopening` is false for the first open.
    fn open(
        &mut self,
        reopening: bool,
        ring: Lent<Self::Ring>,
        reporter: Reporter<Self::Error>,
    ) -> Result<Self::Stream, AudioError>;

    /// Whether `error` ends the stream.
    fn is_fatal(error: &Self::Error) -> bool;
}

/// A stream kept open by its supervisor thread; dropping it closes the stream.
pub(crate) struct Supervised<E> {
    events: SyncSender<Event<E>>,
    thread: Option<JoinHandle<()>>,
}

impl<E> fmt::Debug for Supervised<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Supervised")
    }
}

impl<E: Display + Send + 'static> Supervised<E> {
    /// Opens the stream on a new thread named `name` and returns once it is open. After a
    /// fatal error, the stream is reopened every `retry` until it opens again.
    pub(crate) fn start<O>(
        name: &str,
        opener: O,
        ring: O::Ring,
        retry: Duration,
    ) -> Result<Self, AudioError>
    where
        O: Opener<Error = E>,
    {
        let (events, received) = mpsc::sync_channel(QUEUE);
        let (ready, started) = mpsc::sync_channel(1);
        let thread = {
            let events = events.clone();
            std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || supervise(opener, ring, &events, &received, &ready, retry))
                .map_err(|e| AudioError::Device(format!("audio thread: {e}")))?
        };
        match started.recv() {
            Ok(Ok(())) => Ok(Supervised {
                events,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(AudioError::Device("the audio thread ended".to_owned()))
            }
        }
    }
}

impl<E> Drop for Supervised<E> {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn supervise<O: Opener>(
    mut opener: O,
    ring: O::Ring,
    events: &SyncSender<Event<O::Error>>,
    received: &Receiver<Event<O::Error>>,
    ready: &SyncSender<Result<(), AudioError>>,
    retry: Duration,
) {
    let (back, returned) = mpsc::sync_channel(1);
    let mut generation = 0;
    let lend = |ring| Lent {
        ring: Some(ring),
        back: back.clone(),
    };
    let reporter = |generation| Reporter {
        generation,
        fatal: O::is_fatal,
        events: events.clone(),
    };
    let mut stream = match opener.open(false, lend(ring), reporter(generation)) {
        Ok(stream) => stream,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    loop {
        loop {
            match received.recv() {
                Ok(Event::Error(from, error)) if from == generation => {
                    tracing::warn!(%error, "audio stream failed, reopening");
                    break;
                }
                Ok(Event::Error(..)) => {}
                Ok(Event::Stop) | Err(_) => return,
            }
        }
        drop(stream);
        stream = loop {
            let Ok(ring) = returned.recv_timeout(RING_WAIT) else {
                tracing::warn!("the audio stream kept its ring buffer; it stays closed");
                while let Ok(event) = received.recv() {
                    if matches!(event, Event::Stop) {
                        break;
                    }
                }
                return;
            };
            if stopped(received, retry) {
                return;
            }
            generation += 1;
            if let Ok(stream) = opener.open(true, lend(ring), reporter(generation)) {
                break stream;
            }
        };
    }
}

/// Waits `wait`, or less if the stream is stopped meanwhile.
fn stopped<E>(received: &Receiver<Event<E>>, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        match received.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => return true,
            Err(RecvTimeoutError::Timeout) => return false,
            // An error of a stream that is already closed.
            Ok(Event::Error(..)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use rtrb::{Consumer, Producer, RingBuffer};

    use super::*;

    const RETRY: Duration = Duration::from_millis(10);

    #[derive(Debug)]
    struct Fault {
        fatal: bool,
    }

    impl Display for Fault {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "fault (fatal: {})", self.fatal)
        }
    }

    /// What the fake device saw, shared with the test.
    #[derive(Default)]
    struct Seen {
        /// `reopening` of each call to `open`, failed ones included.
        opens: Vec<bool>,
        /// The reporter of each stream that opened.
        reporters: Vec<Reporter<Fault>>,
    }

    struct FakeOpener {
        seen: Arc<Mutex<Seen>>,
        /// Calls to `open` that fail, from the second one on.
        failing_reopens: usize,
    }

    /// An open fake stream: it holds the ring like device callbacks would.
    struct FakeStream(#[allow(dead_code)] Lent<Producer<f32>>);

    impl Opener for FakeOpener {
        type Ring = Producer<f32>;
        type Stream = FakeStream;
        type Error = Fault;

        fn open(
            &mut self,
            reopening: bool,
            mut ring: Lent<Producer<f32>>,
            reporter: Reporter<Fault>,
        ) -> Result<FakeStream, AudioError> {
            let mut seen = self.seen.lock().unwrap();
            seen.opens.push(reopening);
            if reopening && self.failing_reopens > 0 {
                self.failing_reopens -= 1;
                return Err(AudioError::Device("unplugged".to_owned()));
            }
            // Each stream writes its number once, so the test sees which one has the ring.
            let number = seen.reporters.len() as f32;
            seen.reporters.push(reporter);
            let _ = ring.ring().unwrap().push(number);
            Ok(FakeStream(ring))
        }

        fn is_fatal(error: &Fault) -> bool {
            error.fatal
        }
    }

    fn start(failing_reopens: usize) -> (Supervised<Fault>, Arc<Mutex<Seen>>, Consumer<f32>) {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (producer, consumer) = RingBuffer::new(16);
        let opener = FakeOpener {
            seen: Arc::clone(&seen),
            failing_reopens,
        };
        let stream = Supervised::start("test-stream", opener, producer, RETRY).unwrap();
        (stream, seen, consumer)
    }

    fn report(seen: &Mutex<Seen>, stream: usize, fatal: bool) {
        seen.lock().unwrap().reporters[stream].report(Fault { fatal });
    }

    /// The next sample written to the ring, within one second.
    fn next(consumer: &mut Consumer<f32>) -> Option<f32> {
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if let Ok(sample) = consumer.pop() {
                return Some(sample);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    }

    #[test]
    fn fatal_error_reopens_with_the_same_ring() {
        let (_stream, seen, mut consumer) = start(0);
        assert_eq!(next(&mut consumer), Some(0.0));
        report(&seen, 0, true);
        assert_eq!(next(&mut consumer), Some(1.0));
        assert_eq!(seen.lock().unwrap().opens, [false, true]);
    }

    #[test]
    fn minor_error_keeps_the_stream() {
        let (_stream, seen, mut consumer) = start(0);
        assert_eq!(next(&mut consumer), Some(0.0));
        report(&seen, 0, false);
        std::thread::sleep(RETRY * 10);
        assert_eq!(seen.lock().unwrap().opens, [false]);
    }

    #[test]
    fn failed_reopens_are_retried() {
        let (_stream, seen, mut consumer) = start(2);
        assert_eq!(next(&mut consumer), Some(0.0));
        report(&seen, 0, true);
        assert_eq!(next(&mut consumer), Some(1.0));
        assert_eq!(seen.lock().unwrap().opens, [false, true, true, true]);
    }

    #[test]
    fn errors_of_a_closed_stream_are_ignored() {
        let (_stream, seen, mut consumer) = start(0);
        assert_eq!(next(&mut consumer), Some(0.0));
        report(&seen, 0, true);
        assert_eq!(next(&mut consumer), Some(1.0));
        report(&seen, 0, true);
        std::thread::sleep(RETRY * 10);
        assert_eq!(seen.lock().unwrap().opens, [false, true]);
    }

    #[test]
    fn drop_stops_the_retries() {
        let (stream, seen, mut consumer) = start(usize::MAX);
        assert_eq!(next(&mut consumer), Some(0.0));
        report(&seen, 0, true);
        std::thread::sleep(RETRY * 5);
        let started = Instant::now();
        drop(stream);
        assert!(started.elapsed() < Duration::from_millis(500));
        let opens = seen.lock().unwrap().opens.len();
        std::thread::sleep(RETRY * 5);
        assert_eq!(seen.lock().unwrap().opens.len(), opens);
    }

    #[test]
    fn first_failure_is_returned() {
        struct Failing;
        impl Opener for Failing {
            type Ring = ();
            type Stream = ();
            type Error = Fault;
            fn open(&mut self, _: bool, _: Lent<()>, _: Reporter<Fault>) -> Result<(), AudioError> {
                Err(AudioError::Device("no microphone".to_owned()))
            }
            fn is_fatal(_: &Fault) -> bool {
                true
            }
        }
        let error = Supervised::start("test-stream", Failing, (), RETRY).unwrap_err();
        assert_eq!(error, AudioError::Device("no microphone".to_owned()));
    }
}
