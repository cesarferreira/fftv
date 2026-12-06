use crate::audio::{self, Sink};
use crate::media::{self, Avi, Decode, Length, Packet};
use anyhow::{Context, Result, anyhow, ensure};
use std::ffi::OsString;
use std::io::{self, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdout};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// What to play.
#[derive(Clone)]
pub enum Input {
    File(PathBuf),
    Url(OsString),
}

/// How to decode a video.
#[derive(Clone, Copy)]
pub struct Options {
    /// Frames per second to render.
    pub fps: u16,
    /// Largest decoded frame width in pixels.
    pub width: u16,
    /// Largest decoded frame height in pixels.
    pub height: u16,
    /// Play without audio.
    pub mute: bool,
    /// Where in the input to begin; zero plays from the start.
    pub start: Duration,
}

impl Default for Options {
    /// 24 fps within 640x360, with audio, from the start. Use
    /// `Options { mute: true, ..Options::default() }` so new fields do not
    /// break your code.
    fn default() -> Self {
        Self {
            fps: 24,
            width: 640,
            height: 360,
            mute: false,
            start: Duration::ZERO,
        }
    }
}

/// What [`Player::poll`] wants the caller to do next.
pub enum Poll<'a> {
    /// Show this PNG frame now.
    Frame(&'a [u8]),
    /// Nothing is due yet. Poll again after at most this long.
    Wait(Duration),
    /// Playback is over. Call [`Player::finish`] for the outcome.
    Ended,
}

enum Message {
    /// Sent once, before any frame, after the stream header has been read.
    Start {
        has_audio: bool,
    },
    Frame(Vec<u8>),
}

/// One video being played. FFmpeg decodes on a background thread, audio
/// plays on the default output device, and [`Player::poll`] hands out each
/// video frame when the audio clock reaches it. Dropping the player stops
/// playback.
pub struct Player {
    input: Input,
    options: Options,
    length: Length,
    /// The length carried over from before a seek.
    known: Option<Duration>,
    decoder: Child,
    output: Option<audio::Output>,
    queue: Option<Receiver<Message>>,
    reader: Option<JoinHandle<Result<()>>>,
    clock: Option<Clock>,
    pending: Option<Vec<u8>>,
    index: usize,
    frame: f64,
    last: Vec<u8>,
    shown: bool,
    paused: bool,
    /// Whether the reader has delivered everything it will.
    read_all: bool,
    /// When the stream has been fully read: the moment its audio tail ends.
    tail: Option<Instant>,
}

impl Player {
    /// Starts decoding. It returns immediately; opening the input happens in
    /// the background, and errors surface from [`Player::finish`].
    pub fn start(input: &Input, options: Options) -> Result<Self> {
        let output = if options.mute {
            None
        } else {
            Some(audio::Output::open()?)
        };
        let sink = output.as_ref().map(|o| o.sink().clone());
        let (decoder, stdout, length) = media::spawn(
            input,
            &Decode {
                fps: options.fps,
                width: options.width,
                height: options.height,
                audio: sink.as_ref().map(|s| (s.rate(), s.channels())),
                start: options.start,
            },
        )?;
        let (frames, queue) = mpsc::sync_channel(usize::from(options.fps));
        let reader = thread::Builder::new()
            .name("ffkitty-reader".into())
            .spawn(move || read(stdout, &frames, sink))
            .context("could not start the media reader")?;
        Ok(Self {
            input: input.clone(),
            options,
            length,
            known: None,
            decoder,
            output,
            queue: Some(queue),
            reader: Some(reader),
            clock: None,
            pending: None,
            index: 0,
            frame: 1.0 / f64::from(options.fps.max(1)),
            last: Vec::new(),
            shown: false,
            paused: false,
            read_all: false,
            tail: None,
        })
    }

    /// Where in the video playback is, which includes any `start` offset. It
    /// stays put while paused and is exact right after a seek.
    pub fn position(&self) -> Duration {
        self.options.start + Duration::from_secs_f64(self.index as f64 * self.frame)
    }

    /// The video's length, once FFmpeg has reported it. Live streams have none.
    pub fn duration(&self) -> Option<Duration> {
        self.length.get().copied().or(self.known)
    }

    /// Jumps to `to`, which is clamped to the video, by restarting FFmpeg
    /// there; network sources need a server that allows ranged requests.
    /// Playback resumes if it was paused. Returns `false`, doing nothing, when
    /// the length is unknown, as for live streams. On error the video keeps
    /// playing where it was.
    pub fn seek_to(&mut self, to: Duration) -> Result<bool> {
        let Some(total) = self.duration() else {
            return Ok(false);
        };
        let to = to.min(total.saturating_sub(Duration::from_secs(2)));
        let mut next = Player::start(
            &self.input,
            Options {
                start: to,
                ..self.options
            },
        )?;
        next.known = Some(total);
        *self = next;
        Ok(true)
    }

    /// Jumps `by` forward or back from the current position; see [`Player::seek_to`].
    pub fn seek_by(&mut self, forward: bool, by: Duration) -> Result<bool> {
        let now = self.position();
        self.seek_to(if forward {
            now + by
        } else {
            now.saturating_sub(by)
        })
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if let Some(output) = &self.output {
            output.sink().set_paused(paused);
        }
        if let Some(clock) = &mut self.clock {
            clock.set_paused(paused);
        }
    }

    pub fn toggle_pause(&mut self) -> bool {
        self.set_paused(!self.paused);
        self.paused
    }

    /// The most recently shown frame, for redrawing after a layout change.
    pub fn last_frame(&self) -> Option<&[u8]> {
        self.shown.then_some(self.last.as_slice())
    }

    /// Advances playback without blocking.
    pub fn poll(&mut self) -> Poll<'_> {
        loop {
            let Some(queue) = &self.queue else {
                return Poll::Ended;
            };
            let png = match self.pending.take() {
                Some(png) => png,
                None => match queue.try_recv() {
                    Ok(Message::Start { has_audio }) => {
                        let sink = self.output.as_ref().filter(|_| has_audio);
                        let mut clock = Clock::new(sink.map(|o| o.sink().clone()));
                        clock.set_paused(self.paused);
                        self.clock = Some(clock);
                        continue;
                    }
                    Ok(Message::Frame(png)) => png,
                    Err(TryRecvError::Empty) => return Poll::Wait(Duration::from_millis(5)),
                    Err(TryRecvError::Disconnected) => {
                        self.read_all = true;
                        return self.drain();
                    }
                },
            };
            self.release_clock();
            let Some(clock) = &mut self.clock else {
                return Poll::Ended;
            };
            let pts = self.index as f64 * self.frame;
            match schedule(clock.now(), pts, self.frame) {
                Action::Wait(wait) => {
                    self.pending = Some(png);
                    return Poll::Wait(wait);
                }
                Action::Skip => self.index += 1,
                Action::Show => {
                    self.index += 1;
                    if !png.is_empty() {
                        self.last = png;
                        self.shown = true;
                        return Poll::Frame(&self.last);
                    }
                }
            }
        }
    }

    /// Once the audio has played out and nothing more is coming, keeps time on
    /// the wall clock from where the audio stopped. Otherwise video frames
    /// timed past the end of a slightly shorter audio track never come due.
    fn release_clock(&mut self) {
        let Some(Clock::Audio(sink)) = &self.clock else {
            return;
        };
        let finished = self.reader.as_ref().is_none_or(JoinHandle::is_finished);
        if !finished || !sink.is_drained() || self.paused {
            return;
        }
        let Some(position) = sink.position() else {
            return;
        };
        let now = Instant::now();
        self.clock = Some(Clock::Wall {
            origin: Some(now - Duration::from_secs_f64(position.max(0.0))),
            paused_at: None,
        });
    }

    /// Lets queued audio finish after the last frame.
    fn drain(&mut self) -> Poll<'_> {
        let sink = match &self.clock {
            Some(Clock::Audio(sink)) => sink,
            _ => return Poll::Ended,
        };
        if self.paused || !sink.is_drained() {
            self.tail = None;
            return Poll::Wait(Duration::from_millis(10));
        }
        let tail = *self
            .tail
            .get_or_insert_with(|| Instant::now() + sink.remaining());
        match tail.checked_duration_since(Instant::now()) {
            Some(wait) if !wait.is_zero() => Poll::Wait(wait.min(Duration::from_millis(10))),
            _ => Poll::Ended,
        }
    }

    /// Stops playback. After [`Poll::Ended`] it reports whether the video
    /// played to the end; called earlier it simply stops.
    pub fn finish(mut self) -> Result<()> {
        if !self.read_all {
            // Dropping kills FFmpeg; a deliberate stop is not an error.
            return Ok(());
        }
        let read = self.stop();
        let status = self.decoder.wait().context("could not wait for FFmpeg")?;
        if let Err(error) = read {
            ensure!(
                status.success(),
                "FFmpeg could not open or decode the video ({status})"
            );
            return Err(error);
        }
        ensure!(self.shown, "the input contained no video frames");
        Ok(())
    }

    /// Stops the reader thread. It sees the closed sink or queue at its next
    /// push or send, and once it drops FFmpeg's pipe FFmpeg exits too.
    fn stop(&mut self) -> Result<()> {
        if let Some(output) = &self.output {
            output.sink().close();
        }
        self.queue = None;
        match self.reader.take().map(JoinHandle::join) {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err(anyhow!("the media reader panicked")),
            None => Ok(()),
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.decoder.kill();
        let _ = self.stop();
        let _ = self.decoder.wait();
    }
}

/// Demuxes FFmpeg's output: audio goes to the device queue and video frames
/// to the player, preceded by a [`Message::Start`] that picks the clock.
fn read(stdout: ChildStdout, frames: &SyncSender<Message>, sink: Option<Sink>) -> Result<()> {
    let mut avi = match Avi::new(BufReader::new(stdout)) {
        Ok(avi) => avi,
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(anyhow!("FFmpeg did not return a video stream"));
        }
        Err(error) => return Err(error).context("could not read FFmpeg output"),
    };
    let sink = sink.filter(|_| avi.has_audio());
    let has_audio = sink.is_some();
    if frames.send(Message::Start { has_audio }).is_err() {
        return Ok(());
    }
    forward(&mut avi, frames, sink.as_ref())
}

fn forward(
    avi: &mut Avi<impl Read>,
    frames: &SyncSender<Message>,
    sink: Option<&Sink>,
) -> Result<()> {
    while let Some(packet) = avi.next_packet().context("could not read a media packet")? {
        match packet {
            Packet::Video(png) => {
                if frames.send(Message::Frame(png.to_vec())).is_err() {
                    break;
                }
            }
            Packet::Audio(pcm) => {
                if let Some(sink) = sink {
                    sink.push(pcm);
                }
            }
        }
    }
    Ok(())
}

enum Clock {
    Audio(Sink),
    Wall {
        origin: Option<Instant>,
        paused_at: Option<Instant>,
    },
}

impl Clock {
    fn new(sink: Option<Sink>) -> Self {
        sink.map_or(
            Self::Wall {
                origin: None,
                paused_at: None,
            },
            Self::Audio,
        )
    }

    /// Seconds into the stream, or `None` while audio has not started.
    fn now(&mut self) -> Option<f64> {
        match self {
            Self::Audio(sink) => sink.position(),
            Self::Wall { origin, paused_at } => {
                let now = Instant::now();
                let origin = *origin.get_or_insert(now);
                Some(
                    paused_at
                        .unwrap_or(now)
                        .duration_since(origin)
                        .as_secs_f64(),
                )
            }
        }
    }

    fn set_paused(&mut self, paused: bool) {
        match self {
            // The sink is paused directly by the player.
            Self::Audio(_) => {}
            Self::Wall { origin, paused_at } => {
                let now = Instant::now();
                if paused {
                    paused_at.get_or_insert(now);
                } else if let Some(at) = paused_at.take()
                    && let Some(origin) = origin
                {
                    *origin += now - at;
                }
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Action {
    Wait(Duration),
    Show,
    Skip,
}

/// Shows a frame once the clock reaches it and skips frames already a whole
/// frame late, so slow terminals drop frames instead of falling behind.
fn schedule(clock: Option<f64>, pts: f64, frame: f64) -> Action {
    let Some(clock) = clock else {
        return Action::Wait(Duration::from_millis(5));
    };
    if clock < pts {
        Action::Wait(Duration::from_secs_f64(pts - clock))
    } else if clock - pts >= frame {
        Action::Skip
    } else {
        Action::Show
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_frames_against_the_clock() {
        let frame = 0.04;
        assert_eq!(
            schedule(None, 0.0, frame),
            Action::Wait(Duration::from_millis(5))
        );
        assert_eq!(
            schedule(Some(0.95), 1.0, frame),
            Action::Wait(Duration::from_secs_f64(1.0 - 0.95))
        );
        assert_eq!(schedule(Some(1.0), 1.0, frame), Action::Show);
        assert_eq!(schedule(Some(1.039), 1.0, frame), Action::Show);
        assert_eq!(schedule(Some(1.04), 1.0, frame), Action::Skip);
    }

    #[test]
    fn wall_clock_stands_still_while_paused() {
        let mut clock = Clock::new(None);
        clock.now();
        clock.set_paused(true);
        let paused = clock.now().unwrap();
        thread::sleep(Duration::from_millis(30));
        assert_eq!(clock.now().unwrap(), paused);
        clock.set_paused(false);
        assert!(clock.now().unwrap() - paused < 0.02);
    }
}
