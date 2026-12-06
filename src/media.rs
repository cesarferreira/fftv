use crate::Input;
use anyhow::{Context, Result, ensure};
use std::io::{self, Read};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Default)]
struct Process(Mutex<Option<Child>>);

impl Process {
    fn start<P>(
        &self,
        command: &mut Command,
        interrupted: &AtomicBool,
        take_pipe: impl FnOnce(&mut Child) -> Option<P>,
    ) -> io::Result<P> {
        let mut state = self.0.lock().unwrap();
        if interrupted.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let child = state.insert(command.spawn()?);
        take_pipe(child).ok_or_else(|| io::Error::other("child pipe is unavailable"))
    }

    fn kill(&self) {
        if let Some(child) = self.0.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }

    fn wait(&self) -> io::Result<Option<ExitStatus>> {
        loop {
            {
                let mut state = self.0.lock().unwrap();
                let Some(child) = state.as_mut() else {
                    return Ok(None);
                };
                if let Some(status) = child.try_wait()? {
                    *state = None;
                    return Ok(Some(status));
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[derive(Default)]
struct Processes {
    interrupted: AtomicBool,
    decoder: Process,
}

pub struct Playback(Arc<Processes>);

impl Playback {
    pub fn new() -> Result<Self> {
        let processes = Arc::new(Processes::default());
        let on_signal = Arc::clone(&processes);
        ctrlc::set_handler(move || {
            on_signal.interrupted.store(true, Ordering::Relaxed);
            on_signal.decoder.kill();
        })
        .context("could not install the interrupt handler")?;
        Ok(Self(processes))
    }

    pub fn interrupted(&self) -> bool {
        self.0.interrupted.load(Ordering::Relaxed)
    }

    pub fn decode(
        &self,
        input: &Input,
        fps: u16,
        width: u16,
        height: u16,
        audio: Option<(u32, u16)>,
    ) -> Result<ChildStdout> {
        let mut ffmpeg = Command::new("ffmpeg");
        ffmpeg.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-re"]);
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
            .stderr(Stdio::null());
        self.0
            .decoder
            .start(&mut ffmpeg, &self.0.interrupted, |child| {
                child.stdout.take()
            })
            .context("could not start ffmpeg; install FFmpeg and make sure it is on PATH")
    }

    pub fn stop(&self) {
        self.0.decoder.kill();
    }

    pub fn finish_decoder(&self) -> Result<()> {
        if let Some(status) = self.0.decoder.wait()? {
            ensure!(
                status.success(),
                "FFmpeg could not open or decode the video ({status})"
            );
        }
        Ok(())
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.0.decoder.kill();
        let _ = self.0.decoder.wait();
    }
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
