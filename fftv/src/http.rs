use anyhow::{Result, anyhow, ensure};
use std::io::Read;
use std::time::Duration;
use ureq::{Agent, Body, http::Response};
use url::Url;

const MAX_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;
/// Provider catalogs are parsed as they stream, so they may be larger.
pub(crate) const MAX_CATALOG_BYTES: u64 = 256 * 1024 * 1024;

pub(crate) fn http_url(input: &str) -> Result<Url> {
    let url = Url::parse(input)?;
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.has_host(),
        "expected an HTTP or HTTPS URL"
    );
    Ok(url)
}

pub(crate) fn http_client() -> Agent {
    Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(25)))
        .build()
        .into()
}

pub(crate) fn get(agent: &Agent, url: &Url) -> Result<Response<Body>> {
    agent.get(url.as_str()).call().map_err(|error| match error {
        ureq::Error::StatusCode(status) => anyhow!("server returned HTTP {status}"),
        _ => anyhow!("network request failed"),
    })
}

pub(crate) fn read_limited(input: impl Read, subject: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow!("could not read the {subject}"))?;
    ensure!(
        bytes.len() as u64 <= MAX_RESPONSE_BYTES,
        "{subject} exceeds 32 MiB"
    );
    Ok(bytes)
}
