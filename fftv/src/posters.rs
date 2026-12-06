//! Poster images for movies and series. FFmpeg, which playback already
//! needs, fetches and decodes them, so no image library is added.

use crate::browser::Msg;
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use url::Url;

const WORKERS: usize = 2;
/// Decoded posters kept in memory; the oldest go first.
const KEEP: usize = 48;
const MAX_PNG_BYTES: u64 = 8 * 1024 * 1024;

enum Poster {
    Loading,
    Ready(Vec<u8>),
    Missing,
}

/// Posters by URL, fetched by a small pool of threads. Disabled by default;
/// a disabled set never touches the network.
pub struct Posters {
    map: HashMap<String, Poster>,
    order: VecDeque<String>,
    queue: Option<Sender<String>>,
}

impl Posters {
    pub fn disabled() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            queue: None,
        }
    }

    pub fn start(tx: &Sender<Msg>) -> Self {
        let (queue, jobs) = mpsc::channel::<String>();
        let jobs = Arc::new(Mutex::new(jobs));
        for _ in 0..WORKERS {
            let (tx, jobs) = (tx.clone(), Arc::clone(&jobs));
            thread::spawn(move || {
                loop {
                    let Ok(url) = jobs.lock().expect("poster queue").recv() else {
                        break;
                    };
                    let png = fetch(&url);
                    if tx.send(Msg::Poster(url, png)).is_err() {
                        break;
                    }
                }
            });
        }
        Self {
            queue: Some(queue),
            ..Self::disabled()
        }
    }

    pub fn want(&mut self, url: &str) {
        if url.is_empty() || self.map.contains_key(url) {
            return;
        }
        if let Some(queue) = self.queue.clone() {
            self.remember(url, Poster::Loading);
            let _ = queue.send(url.to_owned());
        }
    }

    pub fn receive(&mut self, url: &str, png: Option<Vec<u8>>) {
        let poster = png.map_or(Poster::Missing, Poster::Ready);
        self.remember(url, poster);
    }

    pub fn png(&self, url: &str) -> Option<&[u8]> {
        match self.map.get(url)? {
            Poster::Ready(png) => Some(png),
            _ => None,
        }
    }

    fn remember(&mut self, url: &str, poster: Poster) {
        if self.map.insert(url.to_owned(), poster).is_none() {
            self.order.push_back(url.to_owned());
        }
        while self.order.len() > KEEP {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
    }
}

/// Fetches an image and returns it as a PNG small enough for a details pane.
/// Anything that is not a plain http(s) URL is refused: the address comes
/// from the provider, and FFmpeg would otherwise open local files.
fn fetch(url: &str) -> Option<Vec<u8>> {
    let parsed = Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
        return None;
    }
    let mut ffmpeg = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .args(["-protocol_whitelist", "http,https,tcp,tls,crypto"])
        .args(["-rw_timeout", "10000000", "-i"])
        .arg(parsed.as_str())
        .args(["-frames:v", "1", "-vf"])
        .arg("scale=w=360:h=540:force_original_aspect_ratio=decrease")
        .args(["-f", "image2pipe", "-c:v", "png", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut png = Vec::new();
    let read = ffmpeg
        .stdout
        .take()?
        .take(MAX_PNG_BYTES)
        .read_to_end(&mut png);
    // Not waiting would leave a zombie; killing first stops an oversized stream.
    let _ = ffmpeg.kill();
    let _ = ffmpeg.wait();
    (read.is_ok() && png.starts_with(b"\x89PNG")).then_some(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_urls_are_fetched() {
        assert!(fetch("file:///etc/passwd").is_none());
        assert!(fetch("concat:/etc/passwd").is_none());
        assert!(fetch("not a url").is_none());
        assert!(fetch("ftp://example.test/a.jpg").is_none());
    }

    #[test]
    fn keeps_only_the_newest_posters() {
        let mut posters = Posters::disabled();
        for n in 0..KEEP + 5 {
            posters.receive(&format!("https://e.test/{n}"), Some(vec![1]));
        }
        assert!(posters.png("https://e.test/0").is_none());
        assert!(
            posters
                .png(&format!("https://e.test/{}", KEEP + 4))
                .is_some()
        );
        assert_eq!(posters.map.len(), KEEP);
    }

    #[test]
    fn decodes_an_image_served_over_http() {
        use std::io::Write;
        use std::net::TcpListener;
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return; // FFmpeg is not installed here.
        }
        let jpeg = Command::new("ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=red:s=64x96",
            ])
            .args(["-frames:v", "1", "-f", "image2pipe", "-c:v", "mjpeg", "-"])
            .output()
            .unwrap()
            .stdout;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/poster.jpg", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request);
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                jpeg.len()
            );
            let _ = socket.write_all(&jpeg);
        });
        let png = fetch(&url).expect("poster decodes");
        // Fitted into the 360x540 box, keeping the 2:3 shape.
        assert_eq!(&png[16..24], [0, 0, 1, 104, 0, 0, 2, 28]);
    }
}
