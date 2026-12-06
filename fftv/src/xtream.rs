//! Fetch programme listings from an Xtream-compatible provider.

use crate::http::{MAX_CATALOG_BYTES, get, http_client, http_url};
use anyhow::{Context, Result, anyhow, ensure};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use std::io::Read;
use ureq::Agent;
use url::Url;

/// A blocking Xtream client that reuses its HTTP agent across requests.
pub struct XtreamClient {
    pub(crate) server: Url,
    username: String,
    password: String,
    agent: Agent,
}

impl XtreamClient {
    /// Create a client using the provider's base URL and account credentials.
    ///
    /// The base URL may include a port and a path prefix. The client connects
    /// to the provider when a fetch method is called.
    pub fn new(
        server: &str,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<Self> {
        let mut server = http_url(server).context("expected an HTTP or HTTPS provider URL")?;
        ensure!(
            server.username().is_empty()
                && server.password().is_none()
                && server.query().is_none()
                && server.fragment().is_none(),
            "use the provider's base URL and enter credentials separately"
        );
        server
            .path_segments_mut()
            .expect("HTTP URL has a path")
            .pop_if_empty()
            .push("");
        let username = username.into();
        let password = password.into();
        ensure!(
            !username.is_empty() && !password.is_empty(),
            "a username and password are required"
        );
        Ok(Self {
            server,
            username,
            password,
            agent: http_client(),
        })
    }

    pub(crate) fn username(&self) -> &str {
        &self.username
    }

    pub(crate) fn password(&self) -> &str {
        &self.password
    }

    /// Fetch the provider's short guide for a live stream.
    ///
    /// Pass `None` for the provider's default limit. An empty guide returns
    /// an empty vector. Listings are returned in the provider's order.
    pub fn short_epg(&self, stream_id: u64, limit: Option<u32>) -> Result<Vec<EpgProgramme>> {
        ensure!(limit != Some(0), "the EPG limit must be positive");
        self.listings("get_short_epg", stream_id, limit)
    }

    /// Fetch the provider's detailed guide for a live stream.
    pub fn channel_epg(&self, stream_id: u64) -> Result<Vec<EpgProgramme>> {
        self.listings("get_simple_data_table", stream_id, None)
    }

    /// Open the full XMLTV feed as a blocking reader over the raw response.
    ///
    /// The caller can feed it to an XMLTV parser or copy it to a file.
    pub fn xmltv(&self) -> Result<impl Read + Send + 'static> {
        let url = self.endpoint("xmltv.php")?;
        let response = get(&self.agent, &url).context("could not fetch the XMLTV guide")?;
        Ok(response.into_body().into_reader())
    }

    fn listings(
        &self,
        action: &str,
        stream_id: u64,
        limit: Option<u32>,
    ) -> Result<Vec<EpgProgramme>> {
        ensure!(stream_id > 0, "the stream ID must be positive");
        let stream_id = stream_id.to_string();
        let mut params = vec![("stream_id", stream_id.as_str())];
        let limit = limit.map(|limit| limit.to_string());
        if let Some(limit) = limit.as_deref() {
            params.push(("limit", limit));
        }
        let response: EpgResponse = self
            .request_json(action, &params)
            .context("could not fetch the programme guide")?;
        Ok(response.epg_listings)
    }

    pub(crate) fn request_json<T: DeserializeOwned>(
        &self,
        action: &str,
        params: &[(&str, &str)],
    ) -> Result<T> {
        let mut url = self.endpoint("player_api.php")?;
        url.query_pairs_mut()
            .append_pair("action", action)
            .extend_pairs(params);
        let response = get(&self.agent, &url)?;
        // Parsed while streaming, so a large catalog is never held as raw bytes.
        let reader = response.into_body().into_reader().take(MAX_CATALOG_BYTES);
        serde_json::from_reader(std::io::BufReader::new(reader))
            .map_err(|_| anyhow!("unexpected provider response; check the server and credentials"))
    }

    fn endpoint(&self, path: &str) -> Result<Url> {
        let mut url = self.server.join(path)?;
        url.query_pairs_mut()
            .append_pair("username", &self.username)
            .append_pair("password", &self.password);
        Ok(url)
    }
}

#[derive(Deserialize)]
struct EpgResponse {
    epg_listings: Vec<EpgProgramme>,
}

/// A programme returned by the Xtream player API.
#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct EpgProgramme {
    #[serde(deserialize_with = "guide_text")]
    pub title: String,
    #[serde(default, deserialize_with = "guide_text")]
    pub description: String,
    /// Start time as formatted by the provider.
    pub start: Option<String>,
    /// End time as formatted by the provider.
    pub end: Option<String>,
    /// Start time in Unix seconds when supplied.
    #[serde(default, deserialize_with = "timestamp")]
    pub start_timestamp: Option<i64>,
    /// End time in Unix seconds when supplied.
    #[serde(default, deserialize_with = "timestamp")]
    pub stop_timestamp: Option<i64>,
}

fn guide_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = Option::<String>::deserialize(deserializer)?.unwrap_or_default();
    // Some compatible providers already return plain text.
    let decoded = STANDARD
        .decode(&text)
        .or_else(|_| STANDARD_NO_PAD.decode(&text))
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|text| !text.chars().any(|c| c.is_control() && !c.is_whitespace()));
    Ok(decoded.unwrap_or(text))
}

fn timestamp<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Timestamp {
        Number(i64),
        Text(String),
    }

    Ok(
        Option::<Timestamp>::deserialize(deserializer)?.and_then(|value| match value {
            Timestamp::Number(seconds) => Some(seconds),
            Timestamp::Text(seconds) => seconds.parse().ok(),
        }),
    )
}
