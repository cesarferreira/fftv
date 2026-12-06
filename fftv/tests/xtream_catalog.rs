use anyhow::Result;
use fftv::catalog::{Kind, load_episodes, load_movies, load_series};
use fftv::xtream::XtreamClient;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;

/// Serves `requests` connections, answering by the `action` query value.
fn provider(
    responses: &'static [(&'static str, &'static str)],
    requests: usize,
) -> Result<XtreamClient> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let client = XtreamClient::new(
        &format!("http://{}", listener.local_addr()?),
        "user",
        "pa ss",
    )?;
    thread::spawn(move || {
        for _ in 0..requests {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header.is_empty() {
                    break;
                }
            }
            let body = responses
                .iter()
                .find(|(action, _)| {
                    line.contains(&format!("action={action}&"))
                        || line.contains(&format!("action={action} "))
                })
                .map_or("[]", |(_, body)| *body);
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    Ok(client)
}

#[test]
fn movies_skip_bad_ids_hide_zero_ratings_and_build_movie_urls() -> Result<()> {
    let client = provider(
        &[
            (
                "get_vod_streams",
                r#"[
                    {"name":"Good","stream_id":7,"category_id":"3","rating":"7.456","container_extension":"mkv","stream_icon":"https://img.test/a.jpg"},
                    {"name":"Unrated","stream_id":"8","rating":0,"category_id":null},
                    {"name":"Broken","stream_id":"abc"}
                ]"#,
            ),
            (
                "get_vod_categories",
                r#"[{"category_id":"3","category_name":"Drama"}]"#,
            ),
        ],
        2,
    )?;
    let movies = load_movies(&client)?;
    assert_eq!(movies.len(), 2);
    assert_eq!(movies[0].kind, Kind::Movie);
    assert_eq!(movies[0].group, "Drama");
    assert_eq!(movies[0].rating, "7.5");
    assert_eq!(movies[0].poster, "https://img.test/a.jpg");
    assert!(movies[0].url.path().ends_with("/movie/user/pa%20ss/7.mkv"));
    assert_eq!(movies[1].rating, "");
    assert!(movies[1].url.path().ends_with("/8.mp4"));
    Ok(())
}

#[test]
fn episodes_sort_by_season_number_and_tolerate_missing_info() -> Result<()> {
    let client = provider(
        &[
            (
                "get_series",
                r#"[{"name":"Show","series_id":5,"cover":"https://img.test/s.jpg","genre":"Drama","releaseDate":"2020-05-01"}]"#,
            ),
            (
                "get_series_info",
                r#"{"episodes":{
                    "10":[{"id":"30","episode_num":1,"title":"Show - S10E01 - Ten","info":[]}],
                    "2":[{"id":"20","episode_num":2,"title":"Two","container_extension":"mkv",
                          "info":{"duration_secs":1500,"plot":"p"}},
                         {"episode_num":3,"title":"No id"}]}}"#,
            ),
        ],
        3,
    )?;
    let series = load_series(&client)?;
    assert_eq!(series[0].meta, "2020 · Drama");
    let episodes = load_episodes(&client, &series[0])?;
    let names: Vec<_> = episodes.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["E02 · Two", "E01 · Ten"]);
    assert!(
        episodes[0]
            .url
            .path()
            .ends_with("/series/user/pa%20ss/20.mkv")
    );
    assert_eq!(episodes[0].runtime.unwrap().as_secs(), 1500);
    // An episode without its own image falls back to the series cover.
    assert_eq!(episodes[1].poster, "https://img.test/s.jpg");
    Ok(())
}
