use anyhow::{Context, Result, ensure};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use url::Url;

pub struct Player {
    binary: PathBuf,
    mute: bool,
    interrupted: Arc<AtomicBool>,
}

impl Player {
    pub fn new(binary: Option<PathBuf>, mute: bool) -> Result<Self> {
        let interrupted = Arc::new(AtomicBool::new(false));
        let on_signal = Arc::clone(&interrupted);
        ctrlc::set_handler(move || on_signal.store(true, Ordering::Relaxed))
            .context("could not set up the interrupt handler")?;
        let binary = binary.unwrap_or_else(|| {
            let name = format!("ffkitty{}", std::env::consts::EXE_SUFFIX);
            std::env::current_exe()
                .ok()
                .map(|path| path.with_file_name(&name))
                .filter(|path| path.is_file())
                .unwrap_or_else(|| name.into())
        });
        Ok(Self {
            binary,
            mute,
            interrupted,
        })
    }

    pub fn interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Relaxed)
    }

    pub fn play(&self, url: &Url) -> Result<()> {
        let mut command = Command::new(&self.binary);
        command
            .arg("--url-stdin")
            .stdin(Stdio::piped())
            .env_remove("FFTV_PASSWORD")
            .env_remove("FFTV_USERNAME");
        if self.mute {
            command.arg("--mute");
        }
        let mut child = command
            .spawn()
            .context("could not start ffkitty. Install it or set --player")?;
        let result = self.watch(&mut child, url);
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.interrupted.store(false, Ordering::Relaxed);
        result
    }

    fn watch(&self, child: &mut Child, url: &Url) -> Result<()> {
        writeln!(
            child
                .stdin
                .take()
                .context("ffkitty input pipe is unavailable")?,
            "{url}"
        )
        .context("could not pass the stream to ffkitty")?;

        let mut forwarded = false;
        loop {
            if let Some(status) = child.try_wait().context("could not wait for ffkitty")? {
                ensure!(
                    status.success() || status.code() == Some(130) || forwarded,
                    "playback ended with {status}"
                );
                return Ok(());
            }
            if self.interrupted() && !forwarded {
                interrupt(child)?;
                forwarded = true;
            }
            thread::sleep(Duration::from_millis(30));
        }
    }
}

#[cfg(unix)]
fn interrupt(child: &mut Child) -> Result<()> {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    match kill(Pid::from_raw(child.id() as i32), Signal::SIGINT) {
        Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
        Err(error) => Err(error).context("could not interrupt ffkitty"),
    }
}

#[cfg(not(unix))]
fn interrupt(child: &mut Child) -> Result<()> {
    thread::sleep(Duration::from_millis(100));
    if child.try_wait()?.is_none() {
        child.kill().context("could not stop ffkitty")?;
    }
    Ok(())
}
