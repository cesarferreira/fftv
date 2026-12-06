use anyhow::{Context, Result, bail};
#[cfg(not(target_os = "macos"))]
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// `streams.yaml`: saved sources, opened with `fftv <name>`.
#[derive(Default, Deserialize, Serialize)]
struct Config {
    streams: BTreeMap<String, Stream>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Stream {
    Xtream {
        server: String,
        username: String,
        /// Prompted for when left out.
        #[serde(skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        /// `ts` (default) or `m3u8`.
        #[serde(skip_serializing_if = "Option::is_none")]
        format: Option<String>,
    },
    M3u {
        /// Path or HTTP(S) URL.
        url: String,
    },
}

pub fn path() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::home_dir().context("no home directory found; use --config")?;
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        Ok(macos_path(&home, xdg.as_deref()))
    }

    #[cfg(not(target_os = "macos"))]
    Ok(ProjectDirs::from("", "", "fftv")
        .context("no config directory found; use --config")?
        .config_dir()
        .join("streams.yaml"))
}

#[cfg(any(target_os = "macos", test))]
fn macos_path(home: &Path, xdg: Option<&Path>) -> PathBuf {
    if let Some(xdg) = xdg.filter(|path| path.is_absolute()) {
        return xdg.join("fftv/streams.yaml");
    }

    let default = home.join(".config/fftv/streams.yaml");
    let legacy = home.join("Library/Application Support/fftv/streams.yaml");
    if matches!(default.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
        && legacy.is_file()
    {
        return legacy;
    }
    default
}

pub fn load(file: Option<PathBuf>, name: &str) -> Result<Stream> {
    let path = match file {
        Some(file) => file,
        None => path()?,
    };
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "no stream named '{name}': could not read {}",
            path.display()
        )
    })?;
    warn_if_readable_by_others(&path);
    let mut config: Config = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("invalid config {}", path.display()))?;
    match config.streams.remove(name) {
        Some(stream) => Ok(stream),
        None => {
            let known: Vec<_> = config.streams.keys().map(String::as_str).collect();
            bail!(
                "no stream named '{name}' in {}; known: {}",
                path.display(),
                known.join(", ")
            )
        }
    }
}

fn ask(label: &str) -> Result<String> {
    print!("{label}: ");
    io::stdout().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        bail!("input ended before the stream was complete");
    }
    Ok(line.trim().to_owned())
}

fn ask_required(label: &str) -> Result<String> {
    let answer = ask(label)?;
    if answer.is_empty() {
        bail!("{label} is required");
    }
    Ok(answer)
}

/// Prompts for a stream and saves it to the streams file. Returns its name.
/// Rewriting the file drops any comments in it.
pub fn add(file: Option<PathBuf>) -> Result<String> {
    let path = match file {
        Some(file) => file,
        None => path()?,
    };
    let mut config = match std::fs::read_to_string(&path) {
        Ok(text) => serde_yaml_ng::from_str(&text)
            .with_context(|| format!("invalid config {}", path.display()))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Config::default(),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    let name = ask_required("Name")?;
    if config.streams.contains_key(&name) || ["xtream", "m3u", "add"].contains(&name.as_str()) {
        bail!("'{name}' is already taken; pick another name");
    }
    let stream = match ask("Type [xtream/m3u] (xtream)")?.as_str() {
        "" | "xtream" => {
            let server = ask_required("Server URL")?;
            let username = ask_required("Username")?;
            let password = rpassword::prompt_password(
                "Password (saved as plain text; leave empty to be asked each time): ",
            )?;
            let format = ask("Format [ts/m3u8] (ts)")?;
            if !["", "ts", "m3u8"].contains(&format.as_str()) {
                bail!("unknown format '{format}'; use ts or m3u8");
            }
            Stream::Xtream {
                server,
                username,
                password: Some(password).filter(|p| !p.is_empty()),
                format: Some(format).filter(|f| !f.is_empty() && f != "ts"),
            }
        }
        "m3u" => Stream::M3u {
            url: ask_required("Playlist path or URL")?,
        },
        other => bail!("unknown type '{other}'; use xtream or m3u"),
    };
    config.streams.insert(name.clone(), stream);

    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    // A temporary file is created private (0600), so passwords are never exposed.
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(serde_yaml_ng::to_string(&config)?.as_bytes())?;
    temp.persist(&path)?;
    println!(
        "Saved '{name}' to {}. Open it with: fftv {name}",
        path.display()
    );
    Ok(name)
}

fn warn_if_readable_by_others(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path)
            && meta.permissions().mode() & 0o077 != 0
        {
            eprintln!(
                "warning: {} holds passwords but others can read it; run: chmod 600 {}",
                path.display(),
                path.display()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_prefers_dot_config_and_falls_back_to_an_existing_legacy_file() -> Result<()> {
        let home = tempfile::tempdir()?;
        let default_dir = home.path().join(".config/fftv");
        let legacy_dir = home.path().join("Library/Application Support/fftv");
        let default = default_dir.join("streams.yaml");
        let legacy = legacy_dir.join("streams.yaml");

        assert_eq!(macos_path(home.path(), None), default);

        std::fs::create_dir_all(legacy_dir)?;
        std::fs::write(&legacy, "streams: {}\n")?;
        assert_eq!(macos_path(home.path(), None), legacy);

        std::fs::create_dir_all(default_dir)?;
        std::fs::write(&default, "streams: {}\n")?;
        assert_eq!(macos_path(home.path(), None), default);
        Ok(())
    }

    #[test]
    fn macos_honors_an_absolute_xdg_config_home() -> Result<()> {
        let home = tempfile::tempdir()?;
        let xdg = home.path().join("custom-config");
        assert_eq!(
            macos_path(home.path(), Some(&xdg)),
            xdg.join("fftv/streams.yaml")
        );
        assert_eq!(
            macos_path(home.path(), Some(Path::new("relative"))),
            home.path().join(".config/fftv/streams.yaml")
        );
        Ok(())
    }

    #[test]
    fn parses_both_types_and_rejects_typos() {
        let ok = "streams:\n  home:\n    type: xtream\n    server: http://x:8080\n    username: u\n    password: p\n  radio:\n    type: m3u\n    url: ./a.m3u\n";
        let config: Config = serde_yaml_ng::from_str(ok).unwrap();
        assert!(matches!(config.streams["home"], Stream::Xtream { .. }));
        assert!(matches!(config.streams["radio"], Stream::M3u { .. }));
        let typo =
            "streams:\n  home:\n    type: xtream\n    server: s\n    username: u\n    pasword: p\n";
        assert!(serde_yaml_ng::from_str::<Config>(typo).is_err());
        let again = serde_yaml_ng::to_string(&config).unwrap();
        assert!(serde_yaml_ng::from_str::<Config>(&again).is_ok());
    }
}
