use crate::player::Input;
use anyhow::{Context, Result};
use std::io::{self, BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

/// Decoding parameters for [`spawn`].
pub struct Decode {
    pub fps: u16,
    pub width: u16,
    pub height: u16,
    /// Output sample rate and channel count, or `None` to drop audio.
    pub audio: Option<(u32, u16)>,
    /// Where in the input to begin.
    pub start: std::time::Duration,
}

/// Starts FFmpeg writing a streaming AVI with PNG video and `f32` PCM audio.
/// The input's total length, filled in once FFmpeg has opened it. It stays
/// empty for live streams.
pub type Length = Arc<OnceLock<Duration>>;

pub fn spawn(input: &Input, decode: &Decode) -> Result<(Child, ChildStdout, Length)> {
    let Decode {
        fps,
        width,
        height,
        audio,
        start,
    } = *decode;
    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg.args(["-hide_banner", "-loglevel", "info", "-nostats", "-nostdin"]);
    if !start.is_zero() {
        ffmpeg.arg("-ss").arg(start.as_secs().to_string());
    }
    let source = match input {
        Input::File(path) => path.as_os_str(),
        Input::Url(url) => {
            ffmpeg.args(["-rw_timeout", "15000000"]);
            url.as_os_str()
        }
    };
    let video_filter = format!(
        "fps={fps}:start_time=0,scale=w='max(1,min({width},{height}*dar))':h='max(1,min({height},{width}/dar))',setsar=1"
    );
    ffmpeg.args(["-i"]).arg(source).args([
        "-map",
        "0:V:0",
        "-vf",
        &video_filter,
        "-c:v",
        "png",
        "-pix_fmt",
        "rgb24",
        "-compression_level",
        "1",
        "-threads:v",
        "2",
    ]);
    if let Some((rate, channels)) = audio {
        ffmpeg
            .args([
                "-map",
                "0:a:0?",
                "-af",
                "aresample=async=1:first_pts=0",
                "-c:a",
                "pcm_f32le",
                "-ar",
            ])
            .arg(rate.to_string())
            .arg("-ac")
            .arg(channels.to_string());
    }
    ffmpeg
        .args([
            "-flush_packets",
            "1",
            "-max_interleave_delta",
            "500000",
            "-f",
            "avi",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = ffmpeg
        .spawn()
        .context("could not start ffmpeg; install FFmpeg and make sure it is on PATH")?;
    let stdout = child
        .stdout
        .take()
        .context("ffmpeg output pipe is unavailable")?;
    let stderr = child
        .stderr
        .take()
        .context("ffmpeg log pipe is unavailable")?;
    let length = Length::default();
    let found = Arc::clone(&length);
    // The log is only read for the length, never shown, because it can hold
    // the stream URL. It must be drained or FFmpeg would block writing it.
    thread::Builder::new()
        .name("ffkitty-log".into())
        .spawn(move || {
            for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                if let Some(length) = parse_length(&String::from_utf8_lossy(&line)) {
                    let _ = found.set(length);
                }
            }
        })
        .context("could not start the ffmpeg log reader")?;
    Ok((child, stdout, length))
}

/// Reads the `  Duration: 00:01:23.45, start: ...` line FFmpeg prints for an input.
fn parse_length(line: &str) -> Option<Duration> {
    let time = line
        .trim_start()
        .strip_prefix("Duration: ")?
        .split(',')
        .next()?;
    let mut parts = time.trim().split(':');
    let hours: f64 = parts.next()?.parse().ok()?;
    let minutes: f64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    let total = hours * 3600.0 + minutes * 60.0 + seconds;
    (total.is_finite() && total > 0.0).then(|| Duration::from_secs_f64(total))
}

pub enum Packet<'a> {
    Video(&'a [u8]),
    Audio(&'a [u8]),
}

/// Reads the streaming AVI written by our FFmpeg process. Its video track is
/// PNG and its optional audio track is interleaved `f32` PCM.
pub struct Avi<R> {
    input: R,
    packet: Vec<u8>,
    has_audio: bool,
}

impl<R: Read> Avi<R> {
    pub fn new(mut input: R) -> io::Result<Self> {
        let mut riff = [0; 12];
        input.read_exact(&mut riff)?;
        if &riff[..4] != b"RIFF" || &riff[8..] != b"AVI " {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected an AVI stream",
            ));
        }

        let mut avi = Self {
            input,
            packet: Vec::new(),
            has_audio: false,
        };
        while let Some((kind, size)) = avi.header()? {
            if &kind == b"LIST" && size >= 4 {
                let mut name = [0; 4];
                avi.input.read_exact(&mut name)?;
                if &name == b"movi" {
                    return Ok(avi);
                }
                if &name == b"hdrl" && size <= 1024 * 1024 {
                    let mut headers = vec![0; size as usize - 4 + size as usize % 2];
                    avi.input.read_exact(&mut headers)?;
                    avi.has_audio |= declares_audio(&headers);
                    continue;
                }
                avi.skip(size - 4)?;
            } else {
                avi.skip(size)?;
            }
        }
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "missing AVI media list",
        ))
    }

    /// Whether the header declares an audio track.
    pub fn has_audio(&self) -> bool {
        self.has_audio
    }

    /// Returns the next packet. A video packet may be empty, which marks a
    /// frame slot the encoder skipped.
    pub fn next_packet(&mut self) -> io::Result<Option<Packet<'_>>> {
        while let Some((kind, size)) = self.header()? {
            match &kind {
                b"00dc" | b"01wb" => {
                    if size == 0 && &kind == b"01wb" {
                        continue;
                    }
                    if size > 16 * 1024 * 1024 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "AVI packet is too large",
                        ));
                    }
                    self.packet.resize(size as usize, 0);
                    self.input.read_exact(&mut self.packet)?;
                    if size % 2 != 0 {
                        self.input.read_exact(&mut [0])?;
                    }
                    let packet = if &kind == b"00dc" {
                        Packet::Video(&self.packet)
                    } else {
                        Packet::Audio(&self.packet)
                    };
                    return Ok(Some(packet));
                }
                b"LIST" | b"RIFF" if size >= 4 => {
                    let mut name = [0; 4];
                    self.input.read_exact(&mut name)?;
                    if !matches!(&name, b"movi" | b"rec " | b"AVIX") {
                        self.skip(size - 4)?;
                    }
                }
                _ => self.skip(size)?,
            }
        }
        Ok(None)
    }

    fn header(&mut self) -> io::Result<Option<([u8; 4], u32)>> {
        let mut header = [0; 8];
        if self.input.read(&mut header[..1])? == 0 {
            return Ok(None);
        }
        self.input.read_exact(&mut header[1..])?;
        let (kind, size) = header.split_at(4);
        Ok(Some((
            kind.try_into().unwrap(),
            u32::from_le_bytes(size.try_into().unwrap()),
        )))
    }

    fn skip(&mut self, size: u32) -> io::Result<()> {
        let padded = u64::from(size) + u64::from(size % 2);
        if io::copy(&mut self.input.by_ref().take(padded), &mut io::sink())? != padded {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
}

/// Looks for a stream header (`strh`) whose type is `auds`.
fn declares_audio(headers: &[u8]) -> bool {
    headers
        .windows(12)
        .any(|w| &w[..4] == b"strh" && &w[8..] == b"auds")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_length_ffmpeg_reports() {
        let line = "  Duration: 01:02:03.50, start: 0.000000, bitrate: 1234 kb/s";
        assert_eq!(parse_length(line), Some(Duration::from_secs_f64(3723.5)));
        assert_eq!(parse_length("  Duration: N/A, bitrate: N/A"), None);
        assert_eq!(parse_length("Input #0, mpegts, from 'x':"), None);
    }

    #[test]
    fn detects_an_audio_stream_header_and_keeps_empty_video_slots() -> io::Result<()> {
        let data = b"RIFF\xff\xff\xff\xffAVI \
            LIST\x24\0\0\0hdrl\
            strh\x04\0\0\0vids\
            strh\x04\0\0\0auds\
            JUNK\x00\0\0\0\
            LIST\xff\xff\xff\xffmovi\
            00dc\0\0\0\0";
        let mut avi = Avi::new(data.as_slice())?;
        assert!(avi.has_audio());
        assert!(matches!(avi.next_packet()?, Some(Packet::Video(b""))));

        let silent = b"RIFF\xff\xff\xff\xffAVI \
            LIST\x10\0\0\0hdrl\
            strh\x04\0\0\0vids\
            LIST\xff\xff\xff\xffmovi";
        assert!(!Avi::new(silent.as_slice())?.has_audio());
        Ok(())
    }

    #[test]
    fn reads_video_and_audio_across_avi_chunk_padding() -> io::Result<()> {
        let data = b"RIFF\xff\xff\xff\xffAVI \
            JUNK\x01\0\0\0xy\
            LIST\xff\xff\xff\xffmovi\
            00dc\x03\0\0\0png\0\
            01wb\x04\0\0\0wave";
        let mut avi = Avi::new(data.as_slice())?;
        assert!(matches!(avi.next_packet()?, Some(Packet::Video(b"png"))));
        assert!(matches!(avi.next_packet()?, Some(Packet::Audio(b"wave"))));
        assert!(avi.next_packet()?.is_none());
        Ok(())
    }
}
