use anyhow::{Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

/// What fftv remembers between sessions, kept in small files next to the
/// favorites.
pub struct Memory {
    /// The channel selected when fftv last closed.
    pub last_channel: Remembered,
    /// The channel list's share of the width, in percent.
    pub list_width: Remembered,
}

impl Memory {
    pub fn beside(favorites: &Path) -> Self {
        Self {
            last_channel: Remembered::beside(favorites, "last-channel"),
            list_width: Remembered::beside(favorites, "list-width"),
        }
    }
}

/// One remembered value, stored as text in its own file.
pub struct Remembered {
    path: PathBuf,
}

impl Remembered {
    fn beside(favorites: &Path, name: &str) -> Self {
        Self {
            path: favorites.with_file_name(name),
        }
    }

    /// The remembered value, if any. A missing or unreadable file means
    /// nothing is remembered.
    pub fn load(&self) -> Option<String> {
        let value = fs::read_to_string(&self.path).ok()?;
        Some(value.trim_end().to_owned()).filter(|value| !value.is_empty())
    }

    pub fn save(&self, value: &str) -> Result<()> {
        if self.load().as_deref() == Some(value) {
            return Ok(());
        }
        let parent = self
            .path
            .parent()
            .context("the data path has no parent directory")?;
        fs::create_dir_all(parent).context("could not create the data directory")?;
        let mut file =
            NamedTempFile::new_in(parent).context("could not create a temporary file")?;
        file.write_all(value.as_bytes())
            .context("could not write a remembered value")?;
        file.persist(&self.path)
            .context("could not save a remembered value")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_values_beside_the_favorites() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let memory = Memory::beside(&directory.path().join("favorites.json"));
        assert_eq!(memory.last_channel.load(), None);
        memory.last_channel.save("m3u:https://example.test/2")?;
        memory.list_width.save("25")?;
        assert_eq!(
            memory.last_channel.load().as_deref(),
            Some("m3u:https://example.test/2")
        );
        assert_eq!(memory.list_width.load().as_deref(), Some("25"));
        assert!(directory.path().join("last-channel").is_file());
        assert!(directory.path().join("list-width").is_file());
        Ok(())
    }
}
