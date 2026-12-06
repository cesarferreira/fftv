use anyhow::Result;
use fftv::xtream::XtreamClient;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use url::Url;

const USERNAME: &str = "a+b/c";
const PASSWORD: &str = "p&# ö";

struct Request {
    path: String,
    query: HashMap<String, String>,
}

fn serve_once(status: &str, body: &'static str) -> Result<(XtreamClient, JoinHandle<Request>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/iptv", listener.local_addr()?);
    let client = XtreamClient::new(&base, USERNAME, PASSWORD)?;
    let status = status.to_owned();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let timeout = Some(Duration::from_secs(5));
        socket.set_read_timeout(timeout).unwrap();
        socket.set_write_timeout(timeout).unwrap();
        let mut reader = BufReader::new(&mut socket);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut request = line.split_whitespace();
        assert_eq!(request.next(), Some("GET"));
        let uri = Url::parse(&format!("http://localhost{}", request.next().unwrap())).unwrap();
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
        }
        write!(
            socket,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        )
        .unwrap();
        let mut query: HashMap<_, _> = uri.query_pairs().into_owned().collect();
        assert_eq!(query.remove("username").as_deref(), Some(USERNAME));
        assert_eq!(query.remove("password").as_deref(), Some(PASSWORD));
        Request {
            path: uri.path().to_owned(),
            query,
        }
    });
    Ok((client, server))
}

#[test]
fn fetches_short_epg_and_decodes_programmes() -> Result<()> {
    let (client, server) = serve_once(
        "200 OK",
        r#"{"epg_listings":[
            {"title":"TW9ybmluZyBOZXdz","description":"Q2Fmw6k=",
             "start":"2026-12-06 08:00:00","end":"2026-12-06 09:00:00",
             "start_timestamp":"1796544000","stop_timestamp":1796547600},
            {"title":"Weather Today","description":null}
        ]}"#,
    )?;

    let programmes = client.short_epg(123, Some(2))?;
    assert_eq!(programmes.len(), 2);
    assert_eq!(programmes[0].title, "Morning News");
    assert_eq!(programmes[0].description, "Café");
    assert_eq!(programmes[0].start.as_deref(), Some("2026-12-06 08:00:00"));
    assert_eq!(programmes[0].end.as_deref(), Some("2026-12-06 09:00:00"));
    assert_eq!(programmes[0].start_timestamp, Some(1796544000));
    assert_eq!(programmes[0].stop_timestamp, Some(1796547600));
    assert_eq!(programmes[1].title, "Weather Today");
    assert!(programmes[1].description.is_empty());
    assert_eq!(programmes[1].start_timestamp, None);

    let request = server.join().unwrap();
    assert_eq!(request.path, "/iptv/player_api.php");
    assert_eq!(request.query["action"], "get_short_epg");
    assert_eq!(request.query["stream_id"], "123");
    assert_eq!(request.query["limit"], "2");
    Ok(())
}

#[test]
fn fetches_detailed_epg_and_handles_empty_listings() -> Result<()> {
    let (client, server) = serve_once("200 OK", r#"{"epg_listings":[]}"#)?;
    assert!(client.channel_epg(123)?.is_empty());
    let request = server.join().unwrap();
    assert_eq!(request.path, "/iptv/player_api.php");
    assert_eq!(request.query["action"], "get_simple_data_table");
    assert_eq!(request.query["stream_id"], "123");
    assert!(!request.query.contains_key("limit"));
    Ok(())
}

#[test]
fn streams_the_full_xmltv_feed() -> Result<()> {
    let xml = r#"<?xml version="1.0"?><tv><channel id="demo.gb"/></tv>"#;
    let (client, server) = serve_once("200 OK", xml)?;
    let mut reader = client.xmltv()?;
    let mut body = String::new();
    reader.read_to_string(&mut body)?;
    assert_eq!(body, xml);
    let request = server.join().unwrap();
    assert_eq!(request.path, "/iptv/xmltv.php");
    assert!(request.query.is_empty());
    Ok(())
}

#[test]
fn reports_provider_errors_without_echoing_credentials() -> Result<()> {
    let (client, server) = serve_once("401 Unauthorized", "provider error")?;
    let error = format!("{:#}", client.short_epg(123, None).unwrap_err());
    assert!(error.contains("HTTP 401"));
    assert!(!error.contains(USERNAME));
    assert!(!error.contains(PASSWORD));
    assert!(!error.contains("password"));
    let request = server.join().unwrap();
    assert!(!request.query.contains_key("limit"));
    Ok(())
}
