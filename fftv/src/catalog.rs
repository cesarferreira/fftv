use crate::http::{get, http_client, http_url, read_limited};
use crate::xtream::XtreamClient;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use ureq::ResponseExt;
use url::Url;

pub struct Channel {
    pub key: String,
    pub name: String,
    pub group: String,
    pub url: Url,
    /// Guide identifiers supplied by an Xtream live catalog.
    pub xtream: Option<XtreamChannelIds>,
    search: String,
}

pub struct XtreamChannelIds {
    /// Live stream ID used by the per-channel player API.
    pub stream_id: u64,
    /// Channel ID used by the provider's XMLTV feed.
    pub epg_channel_id: Option<String>,
}

impl Channel {
    fn new(
        key: String,
        name: &str,
        group: &str,
        id: &str,
        url: Url,
        xtream: Option<XtreamChannelIds>,
    ) -> Self {
        let name = display_text(name);
        let name = if name.is_empty() {
            url.host_str().unwrap_or("Channel").to_owned()
        } else {
            name
        };
        let group = display_text(group);
        let search = format!("{name}\n{group}\n{id}").to_lowercase();
        Self {
            key,
            name,
            group,
            url,
            xtream,
            search,
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        self.search.contains(query)
    }
}

fn display_text(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|character| !character.is_control())
        .collect()
}

pub fn load_xtream(
    server: &str,
    username: &str,
    password: &str,
    extension: &str,
) -> Result<Vec<Channel>> {
    let client = XtreamClient::new(server, username, password)?;
    let streams: Vec<XtreamChannel> = client
        .request_json("get_live_streams", &[])
        .context("could not load the provider's live channels")?;
    let categories: Vec<XtreamCategory> = client
        .request_json("get_live_categories", &[])
        .unwrap_or_default();
    let groups = categories
        .into_iter()
        .map(|category| (category.category_id.into_string(), category.category_name))
        .collect();
    let channels = xtream_channels(
        &client.server,
        username,
        password,
        extension,
        streams,
        &groups,
    );
    ensure!(
        !channels.is_empty(),
        "the provider returned no playable live channels"
    );
    Ok(channels)
}

fn xtream_channels(
    server: &Url,
    username: &str,
    password: &str,
    extension: &str,
    streams: Vec<XtreamChannel>,
    groups: &HashMap<String, String>,
) -> Vec<Channel> {
    let mut stream_base = server.clone();
    stream_base
        .path_segments_mut()
        .expect("HTTP URL has a path")
        .pop_if_empty()
        .extend(["live", username, password]);
    streams
        .into_iter()
        .filter_map(|stream| {
            let id = stream.stream_id.into_string();
            let stream_id = id.parse::<u64>().ok().filter(|&id| id > 0)?;
            let epg_channel_id = match stream.epg_channel_id {
                Value::String(id) if !id.trim().is_empty() => Some(id),
                Value::Number(id) => Some(id.to_string()),
                _ => None,
            };
            let group = stream
                .category_id
                .and_then(|id| groups.get(&id.into_string()))
                .map_or("", String::as_str);
            let mut stream_url = stream_base.clone();
            stream_url
                .path_segments_mut()
                .expect("HTTP URL has a path")
                .push(&format!("{id}.{extension}"));
            let key = favorite_key(&[server.as_str(), &id]);
            let name = if stream.name.trim().is_empty() {
                &id
            } else {
                &stream.name
            };
            let xtream = XtreamChannelIds {
                stream_id,
                epg_channel_id,
            };
            Some(Channel::new(
                key,
                name,
                group,
                &id,
                stream_url,
                Some(xtream),
            ))
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ProviderId {
    Number(u64),
    Text(String),
}

impl ProviderId {
    fn into_string(self) -> String {
        match self {
            Self::Number(id) => id.to_string(),
            Self::Text(id) => id,
        }
    }
}

#[derive(Deserialize)]
struct XtreamChannel {
    name: String,
    stream_id: ProviderId,
    category_id: Option<ProviderId>,
    #[serde(default)]
    epg_channel_id: Value,
}

#[derive(Deserialize)]
struct XtreamCategory {
    category_id: ProviderId,
    category_name: String,
}

pub fn load_m3u(input: &str) -> Result<Vec<Channel>> {
    let (source, base, bytes) = if input.contains("://") {
        let url = http_url(input).context("expected an HTTP or HTTPS playlist URL")?;
        let response = get(&http_client(), &url).context("could not load the playlist")?;
        let base = Url::parse(&response.get_uri().to_string())
            .context("server returned an invalid redirect URL")
            .context("could not load the playlist")?;
        let bytes = read_limited(response.into_body().into_reader(), "channel list")
            .context("could not load the playlist")?;
        (url.into(), Some(base), bytes)
    } else {
        let path = Path::new(input)
            .canonicalize()
            .context("could not find the playlist file")?;
        let input = File::open(&path).context("could not open the playlist file")?;
        let bytes = read_limited(input, "channel list")?;
        (path.to_string_lossy().into_owned(), None, bytes)
    };
    let text = String::from_utf8_lossy(&bytes);
    parse_m3u(&text, &source, base.as_ref())
}

fn parse_m3u(text: &str, source: &str, base: Option<&Url>) -> Result<Vec<Channel>> {
    let mut channels = Vec::new();
    let mut metadata = ("", "", "");
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.starts_with("#EXT-X-") {
            bail!("this is an HLS stream; open it directly with ffkitty");
        }
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            metadata = extinf(info);
        } else if let Some(group) = line.strip_prefix("#EXTGRP:") {
            metadata.1 = group;
        } else if !line.is_empty() && !line.starts_with('#') {
            let (title, group, id) = std::mem::take(&mut metadata);
            let Some(url) = stream_url(line, base) else {
                continue;
            };
            let key = if !id.is_empty() {
                favorite_key(&[source, id, title, group])
            } else if !title.is_empty() {
                favorite_key(&[source, title, group])
            } else {
                favorite_key(&[source, url.as_str()])
            };
            channels.push(Channel::new(key, title, group, id, url, None));
        }
    }
    ensure!(
        !channels.is_empty(),
        "the playlist contains no playable channels"
    );
    Ok(channels)
}

fn extinf(info: &str) -> (&str, &str, &str) {
    let mut quoted = false;
    let title = info.char_indices().find_map(|(index, character)| {
        if character == '"' {
            quoted = !quoted;
        }
        (character == ',' && !quoted).then_some(index)
    });
    let (metadata, name) = title.map_or((info, ""), |index| (&info[..index], &info[index + 1..]));
    (
        name.trim(),
        attribute(metadata, "group-title"),
        attribute(metadata, "tvg-id"),
    )
}

fn attribute<'a>(mut metadata: &'a str, name: &str) -> &'a str {
    // Attribute names and values are separated by whitespace, except within quotes.
    while !metadata.trim_start().is_empty() {
        metadata = metadata.trim_start();
        let end = metadata
            .find(|ch: char| ch == '=' || ch.is_whitespace())
            .unwrap_or(metadata.len());
        let key = &metadata[..end];
        metadata = &metadata[end..];
        let Some(value) = metadata.strip_prefix('=') else {
            continue;
        };
        let (value, rest) = if let Some(quoted) = value.strip_prefix('"') {
            quoted.split_once('"').unwrap_or((quoted, ""))
        } else {
            value.split_once(char::is_whitespace).unwrap_or((value, ""))
        };
        if key == name {
            return value.trim();
        }
        metadata = rest;
    }
    ""
}

fn stream_url(input: &str, base: Option<&Url>) -> Option<Url> {
    if input.chars().any(char::is_control) || input.len() > 32_768 {
        return None;
    }
    let url = Url::parse(input)
        .or_else(|error| base.map_or(Err(error), |base| base.join(input)))
        .ok()?;
    (matches!(
        url.scheme(),
        "http" | "https" | "rtsp" | "rtsps" | "rtmp" | "rtmps" | "udp" | "rtp" | "srt"
    ) && url.has_host()
        && url.as_str().len() <= 32_768)
        .then_some(url)
}

fn favorite_key(parts: &[&str]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part.as_bytes());
    }
    format!("{:x}", digest.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m3u_handles_quoted_commas_relative_urls_and_unsupported_schemes() -> Result<()> {
        let base = Url::parse("https://example.test/playlists/main.m3u")?;
        let text = "\u{feff}#EXTM3U\r\n\
            #EXTINF:-1 tvg-id=demo group-title=\"News, Local\",Demo, HD\n\
            ../streams/demo.m3u8\n\
            #EXTINF:-1,Invalid\nfile:///tmp/example\n\
            #EXTINF:-1,Plain\n#EXTGRP:Test Group\nhttps://example.test/live.ts\n";
        let channels = parse_m3u(text, base.as_str(), Some(&base))?;
        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].name, "Demo, HD");
        assert_eq!(channels[0].group, "News, Local");
        assert_eq!(
            channels[0].url.as_str(),
            "https://example.test/streams/demo.m3u8"
        );
        assert_eq!(channels[1].group, "Test Group");
        assert!(channels[0].xtream.is_none());
        assert!(channels[0].matches("demo, hd"));
        assert!(channels[0].matches("local"));
        Ok(())
    }

    #[test]
    fn xtream_escapes_credentials_and_keeps_favorites_across_password_changes() -> Result<()> {
        let client = XtreamClient::new("https://example.test/iptv", "user/name", "p?#")?;
        let server = &client.server;
        let channels = || {
            serde_json::from_str(
                r#"[
                    {"name":"Demo","stream_id":2,"category_id":"4","epg_channel_id":"demo.gb"},
                    {"name":"Other","stream_id":"3","epg_channel_id":null},
                    {"name":"Another","stream_id":4},
                    {"name":"No guide","stream_id":5,"epg_channel_id":false}
                ]"#,
            )
            .unwrap()
        };
        let groups = [("4".to_string(), "News".to_string())].into();
        let original = xtream_channels(server, "user/name", "p?#", "ts", channels(), &groups);
        let changed = xtream_channels(server, "user/name", "next", "m3u8", channels(), &groups);
        assert_eq!(
            original[0].url.as_str(),
            "https://example.test/iptv/live/user%2Fname/p%3F%23/2.ts"
        );
        assert_eq!(changed[0].group, "News");
        assert_eq!(original[0].key, changed[0].key);
        let ids = original[0].xtream.as_ref().unwrap();
        assert_eq!(ids.stream_id, 2);
        assert_eq!(ids.epg_channel_id.as_deref(), Some("demo.gb"));
        assert_eq!(original[1].xtream.as_ref().unwrap().epg_channel_id, None);
        assert_eq!(original[2].xtream.as_ref().unwrap().epg_channel_id, None);
        assert_eq!(original[3].xtream.as_ref().unwrap().epg_channel_id, None);
        Ok(())
    }
}
