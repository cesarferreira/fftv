use ffkitty::{Input, Options, Player, Poll};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn wait_for_frame(player: &mut Player) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        match player.poll() {
            Poll::Frame(_) => return,
            Poll::Wait(wait) => std::thread::sleep(wait.min(Duration::from_millis(10))),
            Poll::Ended => panic!("video ended before a frame"),
        }
    }
    panic!("no frame within 20 seconds");
}

#[test]
fn seeks_back_and_forth_and_clamps_to_the_video() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("clip.mp4");
    let made = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=d=30:s=64x48:r=10",
        ])
        .args(["-pix_fmt", "yuv420p"])
        .arg(&file)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(made.success());

    let options = Options {
        mute: true,
        width: 64,
        height: 48,
        ..Options::default()
    };
    let mut player = Player::start(&Input::File(file), options).unwrap();
    wait_for_frame(&mut player);
    assert_eq!(player.duration(), Some(Duration::from_secs(30)));

    assert!(player.seek_by(true, Duration::from_secs(10)).unwrap());
    // The first frame had been shown, so the jump is from just past zero.
    assert!(player.position().abs_diff(Duration::from_secs(10)) < Duration::from_millis(200));
    wait_for_frame(&mut player);
    assert_eq!(player.duration(), Some(Duration::from_secs(30)));

    assert!(player.seek_by(false, Duration::from_secs(60)).unwrap());
    assert_eq!(player.position(), Duration::ZERO);

    assert!(player.seek_to(Duration::from_secs(500)).unwrap());
    assert_eq!(player.position(), Duration::from_secs(28));
}
