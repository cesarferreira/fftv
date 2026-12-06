use anyhow::Result;
use ffkitty::{Input, Options, Player};
use fftv::catalog::{Channel, Kind};
use std::ffi::OsString;
use std::time::Duration;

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
    pub started: bool,
    pub fullscreen: bool,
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
            started: false,
            fullscreen,
        })
    }

    pub fn toggle_pause(&mut self) {
        self.player.toggle_pause();
    }

    /// Jumps `by` earlier or later. Live streams, which have no length, do not seek.
    pub fn seek(&mut self, forward: bool, by: Duration, message: &mut Option<String>) {
        if self.target.kind == Kind::Live || !self.started {
            return;
        }
        if let Err(error) = self.player.seek_by(forward, by) {
            *message = Some(format!("{error:#}"));
        }
    }

    /// What the player pane shows. `programme` is the title on air, for live channels.
    pub fn state(&self, programme: Option<String>) -> NowPlaying {
        NowPlaying {
            name: self.target.name.clone(),
            kind: self.target.kind,
            started: self.started,
            paused: self.player.paused(),
            position: self.player.position(),
            runtime: self.player.duration().or(self.target.runtime),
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
