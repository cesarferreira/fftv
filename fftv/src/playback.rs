use anyhow::Result;
use ffkitty::{Input, Options, Player};
use fftv::catalog::{Channel, Kind};
use std::ffi::OsString;
use std::time::{Duration, Instant};

/// What to play, copied out of the catalog.
#[derive(Clone)]
pub struct Target {
    pub key: String,
    pub name: String,
    pub kind: Kind,
    url: String,
    runtime: Option<Duration>,
    /// Live stream ID, for the programme guide.
    pub stream_id: Option<u64>,
}

impl Target {
    pub fn of(channel: &Channel) -> Self {
        Self {
            key: channel.key.clone(),
            name: channel.name.clone(),
            kind: channel.kind,
            url: channel.url.to_string(),
            runtime: channel.runtime,
            stream_id: (channel.kind == Kind::Live)
                .then(|| channel.xtream.as_ref().map(|ids| ids.stream_id))
                .flatten(),
        }
    }
}

pub struct Playback {
    pub player: Player,
    pub target: Target,
    /// The options playback actually started with, e.g. muted after a fallback.
    options: Options,
    pub started: bool,
    pub fullscreen: bool,
    /// Where in the programme playback began.
    offset: Duration,
    /// Time spent playing before the current run.
    played: Duration,
    /// When the current run of playing began; `None` while paused or connecting.
    pub since: Option<Instant>,
}

impl Playback {
    pub fn start(
        target: Target,
        offset: Duration,
        options: Options,
        fullscreen: bool,
    ) -> Result<Self> {
        let input = Input::Url(OsString::from(&target.url));
        let player = Player::start(
            &input,
            Options {
                start: offset,
                ..options
            },
        )?;
        Ok(Self {
            player,
            target,
            options,
            started: false,
            fullscreen,
            offset,
            played: Duration::ZERO,
            since: None,
        })
    }

    fn position(&self) -> Duration {
        self.offset + self.played + self.since.map_or(Duration::ZERO, |s| s.elapsed())
    }

    pub fn toggle_pause(&mut self) {
        let paused = self.player.toggle_pause();
        if !self.started {
            return;
        }
        if paused {
            self.played += self.since.take().map_or(Duration::ZERO, |s| s.elapsed());
        } else {
            self.since = Some(Instant::now());
        }
    }

    /// Restarts playback `by` earlier or later. Live streams cannot seek.
    pub fn seek(self, forward: bool, by: Duration, message: &mut Option<String>) -> Option<Self> {
        if self.target.kind == Kind::Live || !self.started {
            return Some(self);
        }
        let now = self.position();
        let mut to = if forward {
            now + by
        } else {
            now.saturating_sub(by)
        };
        if let Some(runtime) = self.target.runtime {
            to = to.min(runtime.saturating_sub(Duration::from_secs(5)));
        }
        let (target, fullscreen, options) = (self.target.clone(), self.fullscreen, self.options);
        drop(self);
        match Playback::start(target, to, options, fullscreen) {
            Ok(playback) => Some(playback),
            Err(error) => {
                *message = Some(format!("{error:#}"));
                None
            }
        }
    }

    /// What the player pane shows. `programme` is the title on air, for live channels.
    pub fn state(&self, programme: Option<String>) -> NowPlaying {
        NowPlaying {
            name: self.target.name.clone(),
            kind: self.target.kind,
            started: self.started,
            paused: self.player.paused(),
            position: self.position(),
            runtime: self.target.runtime,
            programme,
        }
    }
}

/// What the player pane shows.
pub struct NowPlaying {
    pub name: String,
    pub kind: Kind,
    pub started: bool,
    pub paused: bool,
    pub position: Duration,
    pub runtime: Option<Duration>,
    /// Title of the programme on air, for live channels.
    pub programme: Option<String>,
}
