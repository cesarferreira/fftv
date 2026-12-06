use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, OutputCallbackInfo, SampleFormat, SizedSample, Stream, StreamConfig};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The default audio output device, fed from a sample queue. It doubles as the
/// playback clock because it counts the samples the device has consumed.
pub struct Output {
    _stream: Stream,
    sink: Sink,
}

impl Output {
    pub fn open() -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .context("no audio output device found; use --mute to play without sound")?;
        let supported = device
            .default_output_config()
            .context("could not read the audio output format; use --mute to play without sound")?;
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let sink = Sink {
            state: Arc::default(),
            rate: config.sample_rate,
            channels: config.channels,
        };
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, &config, &sink),
            SampleFormat::F64 => build::<f64>(&device, &config, &sink),
            SampleFormat::I16 => build::<i16>(&device, &config, &sink),
            SampleFormat::I32 => build::<i32>(&device, &config, &sink),
            SampleFormat::I8 => build::<i8>(&device, &config, &sink),
            SampleFormat::U16 => build::<u16>(&device, &config, &sink),
            SampleFormat::U8 => build::<u8>(&device, &config, &sink),
            other => bail!("unsupported audio output format {other}; use --mute"),
        }?;
        stream.play().context("could not start audio playback")?;
        Ok(Self {
            _stream: stream,
            sink,
        })
    }

    pub fn sink(&self) -> &Sink {
        &self.sink
    }
}

fn build<T>(device: &cpal::Device, config: &StreamConfig, sink: &Sink) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let state = Arc::clone(&sink.state);
    let channels = usize::from(config.channels).max(1);
    device
        .build_output_stream(
            *config,
            move |data: &mut [T], info: &OutputCallbackInfo| {
                let timestamp = info.timestamp();
                let latency = timestamp.playback.duration_since(timestamp.callback);
                let mut state = lock(&state);
                let queued = if state.paused { 0 } else { state.samples.len() };
                let available = queued.min(data.len());
                let available = available - available % channels;
                for (out, sample) in data.iter_mut().zip(state.samples.drain(..available)) {
                    *out = T::from_sample(sample);
                }
                data[available..].fill(T::EQUILIBRIUM);

                let frames = (available / channels) as u64;
                state.last = Some(Chunk {
                    start: state.played,
                    frames,
                    audible_at: Instant::now() + latency,
                    latency,
                });
                state.played += frames;
            },
            |_| {},
            None,
        )
        .context("could not open the audio output; use --mute to play without sound")
}

/// How far decoded audio may run ahead of the speakers.
const QUEUE_LIMIT: Duration = Duration::from_secs(2);
/// The longest a push waits for the device before queueing anyway.
const MAX_PUSH_WAIT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct State {
    samples: VecDeque<f32>,
    /// Frames of real audio handed to the device so far.
    played: u64,
    last: Option<Chunk>,
    /// While paused the device plays silence and the clock stands still.
    paused: bool,
    /// The position reported while paused, captured when pausing.
    frozen: Option<f64>,
    /// Set when playback stops so a waiting push returns immediately.
    closed: bool,
}

/// The most recent buffer handed to the device.
struct Chunk {
    start: u64,
    frames: u64,
    audible_at: Instant,
    latency: Duration,
}

/// A handle that queues decoded audio and reports what is currently audible.
#[derive(Clone)]
pub struct Sink {
    state: Arc<Mutex<State>>,
    rate: u32,
    channels: u16,
}

impl Sink {
    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Queues interleaved little-endian `f32` samples. Once more than
    /// [`QUEUE_LIMIT`] is queued it waits for the device to catch up, which
    /// back-pressures FFmpeg. While playing, the wait is bounded so a stalled
    /// device cannot hang the reader; while paused it lasts until resume or
    /// [`Sink::close`].
    pub fn push(&self, pcm: &[u8]) {
        let limit =
            (QUEUE_LIMIT.as_secs_f64() * f64::from(self.rate) * f64::from(self.channels)) as usize;
        let mut deadline = Instant::now() + MAX_PUSH_WAIT;
        loop {
            let state = lock(&self.state);
            if state.closed {
                return;
            }
            if state.samples.len() <= limit {
                break;
            }
            if state.paused {
                deadline = Instant::now() + MAX_PUSH_WAIT;
            } else if Instant::now() >= deadline {
                break;
            }
            drop(state);
            std::thread::sleep(Duration::from_millis(10));
        }
        let samples = pcm
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b));
        lock(&self.state).samples.extend(samples);
    }

    pub fn set_paused(&self, paused: bool) {
        let mut state = lock(&self.state);
        if paused && !state.paused {
            state.frozen = state.position(self.rate);
        } else if !paused {
            state.frozen = None;
        }
        state.paused = paused;
    }

    /// Stops accepting audio and silences the device.
    pub fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.paused = true;
        state.samples.clear();
    }

    /// Whether every queued sample has been handed to the device.
    pub fn is_drained(&self) -> bool {
        lock(&self.state).samples.is_empty()
    }

    /// Seconds of the stream that are audible right now, or `None` before the
    /// device has asked for any audio. It stops advancing when the queue runs
    /// dry, so video waits for audio instead of drifting ahead of it.
    pub fn position(&self) -> Option<f64> {
        let state = lock(&self.state);
        state.frozen.or_else(|| state.position(self.rate))
    }

    /// How long until everything queued so far has been heard.
    pub fn remaining(&self) -> Duration {
        let state = lock(&self.state);
        let queued = state.samples.len() / usize::from(self.channels).max(1);
        let latency = state.last.as_ref().map_or(Duration::ZERO, |c| c.latency);
        Duration::from_secs_f64(queued as f64 / f64::from(self.rate.max(1))) + latency
    }
}

impl State {
    fn position(&self, rate: u32) -> Option<f64> {
        let chunk = self.last.as_ref()?;
        Some(position(
            chunk.start,
            chunk.frames,
            rate,
            signed_seconds(Instant::now(), chunk.audible_at),
        ))
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn signed_seconds(now: Instant, then: Instant) -> f64 {
    match now.checked_duration_since(then) {
        Some(elapsed) => elapsed.as_secs_f64(),
        None => -(then - now).as_secs_f64(),
    }
}

/// The audible stream position `since` seconds after the first frame of the
/// latest chunk reached the speakers, capped at the end of that chunk.
fn position(start: u64, frames: u64, rate: u32, since: f64) -> f64 {
    let rate = f64::from(rate.max(1));
    (start as f64 / rate + since).min((start + frames) as f64 / rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_tracks_the_audible_chunk_and_stops_on_underrun() {
        // 1 s already played, a 0.25 s chunk now playing.
        assert_eq!(position(48_000, 12_000, 48_000, 0.1), 1.1);
        // Still in the device pipeline: earlier audio is what is audible.
        assert_eq!(position(48_000, 12_000, 48_000, -0.05), 0.95);
        // The queue ran dry, so time stops at the last real sample.
        assert_eq!(position(48_000, 12_000, 48_000, 2.0), 1.25);
    }

    #[test]
    fn position_freezes_the_moment_playback_pauses() {
        let sink = Sink {
            state: Arc::default(),
            rate: 48_000,
            channels: 2,
        };
        lock(&sink.state).last = Some(Chunk {
            start: 0,
            frames: 48_000,
            audible_at: Instant::now(),
            latency: Duration::ZERO,
        });
        sink.set_paused(true);
        let paused = sink.position().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(sink.position(), Some(paused));
        sink.set_paused(false);
        assert!(sink.position().unwrap() > paused);
    }
}
