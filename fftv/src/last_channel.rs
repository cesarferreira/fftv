use anyhow::{Context, Result};
use std::fs;
use std::io;
use std::path::PathBuf;
use tempfile::NamedTempFile;

/// The channel that was selected when fftv last closed, so the next session
/// opens on it.
pub struct LastChannel {
    path: PathBuf,
}

impl LastChannel {
    /// Keeps the key in a `last-channel` file next to the favorites file.
    pub fn beside(favorites: &std::path::Path) -> Self {
        Self {
            path: favorites.with_file_name("last-channel"),
        }
    }

    /// The remembered channel key, if any. A missing or unreadable file
    /// means nothing is remembered.
    pub fn load(&self) -> Option<String> {
        match fs::read_to_string(&self.path) {
            Ok(key) => Some(key.trim_end().to_owned()).filter(|key| !key.is_empty()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => None,
        }
    }

    pub fn save(&self, key: &str) -> Result<()> {
        if self.load().as_deref() == Some(key) {
            return Ok(());
        }
        let parent = self
            .path
            .parent()
            .context("last channel path has no parent directory")?;
        fs::create_dir_all(parent).context("could not create the data directory")?;
        let mut file =
            NamedTempFile::new_in(parent).context("could not create a temporary file")?;
        io::Write::write_all(file.as_file_mut(), key.as_bytes())
            .context("could not write the last channel")?;
        file.persist(&self.path)
            .context("could not save the last channel")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_a_channel_beside_the_favorites() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let last = LastChannel::beside(&directory.path().join("favorites.json"));
        assert_eq!(last.load(), None);
        last.save("m3u:https://example.test/2")?;
        assert_eq!(last.load().as_deref(), Some("m3u:https://example.test/2"));
        assert!(directory.path().join("last-channel").is_file());
        Ok(())
    }
}
