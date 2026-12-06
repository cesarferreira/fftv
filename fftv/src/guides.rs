use crate::browser::Msg;
use fftv::xtream::{EpgProgramme, XtreamClient};
use std::collections::HashMap;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Programmes fetched per channel.
const LIMIT: u32 = 8;
const WORKERS: usize = 4;
/// A guide is refreshed after this long, or sooner once it has run out.
const MAX_AGE: Duration = Duration::from_secs(30 * 60);
const RUN_OUT_AGE: Duration = Duration::from_secs(2 * 60);
const RETRY_AFTER: Duration = Duration::from_secs(60);

enum Guide {
    Loading,
    Ready(Vec<EpgProgramme>, Instant),
    Failed(Instant),
}

/// Programme guides by live stream ID, fetched by a small pool of threads.
pub struct Guides {
    map: HashMap<u64, Guide>,
    queue: Option<Sender<u64>>,
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Guides {
    /// For sources without a provider: nothing is ever fetched.
    pub fn disabled() -> Self {
        Self {
            map: HashMap::new(),
            queue: None,
        }
    }

    pub fn start(client: &Arc<XtreamClient>, tx: &Sender<Msg>) -> Self {
        let (queue, jobs) = mpsc::channel::<u64>();
        let jobs = Arc::new(Mutex::new(jobs));
        for _ in 0..WORKERS {
            let (client, tx, jobs) = (Arc::clone(client), tx.clone(), Arc::clone(&jobs));
            thread::spawn(move || {
                loop {
                    let Ok(id) = jobs.lock().expect("guide queue").recv() else {
                        break;
                    };
                    let listings = client.short_epg(id, Some(LIMIT)).ok();
                    if tx.send(Msg::Guide(id, listings)).is_err() {
                        break;
                    }
                }
            });
        }
        Self {
            map: HashMap::new(),
            queue: Some(queue),
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Requests the guide unless it is loaded and fresh. Failed fetches are
    /// retried after a minute, and a guide whose programmes have all ended is
    /// refreshed, so a session left open all day keeps a current guide.
    pub fn want(&mut self, id: u64) {
        let Some(queue) = &self.queue else {
            return;
        };
        let stale = match self.map.get(&id) {
            None => true,
            Some(Guide::Loading) => false,
            Some(Guide::Failed(at)) => at.elapsed() > RETRY_AFTER,
            Some(Guide::Ready(listings, at)) => {
                at.elapsed() > MAX_AGE
                    || (at.elapsed() > RUN_OUT_AGE && on_air(listings).is_empty())
            }
        };
        if !stale {
            return;
        }
        match self.map.get_mut(&id) {
            // Keep showing the old guide while it refreshes.
            Some(Guide::Ready(_, at)) => *at = Instant::now(),
            _ => {
                self.map.insert(id, Guide::Loading);
            }
        }
        let _ = queue.send(id);
    }

    pub fn receive(&mut self, id: u64, listings: Option<Vec<EpgProgramme>>) {
        let now = Instant::now();
        match (listings, self.map.get(&id)) {
            (Some(listings), _) => {
                self.map.insert(id, Guide::Ready(listings, now));
            }
            // A failed refresh keeps the guide that is already there.
            (None, Some(Guide::Ready(..))) => {}
            (None, _) => {
                self.map.insert(id, Guide::Failed(now));
            }
        }
    }

    /// The programmes from the one on air onwards, once loaded.
    pub fn upcoming(&self, id: u64) -> Option<&[EpgProgramme]> {
        match self.map.get(&id)? {
            Guide::Ready(listings, _) => Some(on_air(listings)),
            _ => None,
        }
    }

    pub fn loading(&self, id: u64) -> bool {
        matches!(self.map.get(&id), None | Some(Guide::Loading))
    }

    /// The title of the programme on air now.
    pub fn current(&self, id: u64) -> Option<String> {
        let now = unix_now();
        self.upcoming(id)?
            .first()
            .filter(|p| p.start_timestamp.is_none_or(|start| start <= now))
            .map(|p| p.title.clone())
    }
}

fn on_air(listings: &[EpgProgramme]) -> &[EpgProgramme] {
    let now = unix_now();
    let first = listings
        .iter()
        .position(|p| p.stop_timestamp.is_none_or(|stop| stop > now))
        .unwrap_or(listings.len());
    &listings[first..]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn programme(title: &str, start: i64, stop: i64) -> EpgProgramme {
        serde_json::from_value(serde_json::json!({
            "title": title, "start_timestamp": start, "stop_timestamp": stop
        }))
        .unwrap()
    }

    #[test]
    fn finished_programmes_drop_out_and_a_failed_refresh_keeps_the_old_guide() {
        let now = unix_now();
        let mut guides = Guides::disabled();
        guides.receive(
            1,
            Some(vec![
                programme("Old", now - 7200, now - 3600),
                programme("Now", now - 60, now + 60),
                programme("Next", now + 60, now + 600),
            ]),
        );
        assert_eq!(guides.current(1).as_deref(), Some("Now"));
        assert_eq!(guides.upcoming(1).unwrap().len(), 2);
        guides.receive(1, None);
        assert_eq!(guides.current(1).as_deref(), Some("Now"));

        // Nothing loaded yet: a failure is remembered rather than shown as empty.
        guides.receive(2, None);
        assert!(guides.upcoming(2).is_none() && !guides.loading(2));
        // A guide that has fully ended has no programme on air.
        guides.receive(3, Some(vec![programme("Over", now - 600, now - 60)]));
        assert_eq!(guides.current(3), None);
    }
}
