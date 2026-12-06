use anyhow::{Context, Result};
use directories::ProjectDirs;
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

pub struct Favorites {
    path: PathBuf,
    keys: BTreeSet<String>,
}

impl Favorites {
    pub fn open(path: Option<PathBuf>) -> Result<Self> {
        let path = match path {
            Some(path) => std::path::absolute(path)?,
            None => ProjectDirs::from("", "", "fftv")
                .context("no data directory found; specify --favorites-file")?
                .data_local_dir()
                .join("favorites.json"),
        };
        let keys = read_keys(&path)?;
        Ok(Self { path, keys })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn contains(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    pub fn toggle(&mut self, key: &str) -> Result<()> {
        let parent = self
            .path
            .parent()
            .context("favorites path has no parent directory")?;
        fs::create_dir_all(parent).context("could not create the favorites directory")?;
        let mut lock_name = self.path.as_os_str().to_os_string();
        lock_name.push(".lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_name)
            .context("could not open the favorites lock")?;
        lock.lock().context("could not lock favorites")?;

        let mut keys = read_keys(&self.path)?;
        if !keys.remove(key) {
            keys.insert(key.to_owned());
        }
        let mut updated =
            NamedTempFile::new_in(parent).context("could not create a temporary favorites file")?;
        serde_json::to_writer(updated.as_file_mut(), &keys).context("could not write favorites")?;
        updated
            .as_file()
            .sync_all()
            .context("could not sync favorites")?;
        updated
            .persist(&self.path)
            .context("could not save favorites")?;
        self.keys = keys;
        Ok(())
    }
}

fn read_keys(path: &Path) -> Result<BTreeSet<String>> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(file).context("could not read the favorites file"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error).context("could not open the favorites file"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reloads_before_writing_to_preserve_another_sessions_favorites() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("favorites.json");
        let mut first = Favorites::open(Some(path.clone()))?;
        let mut second = Favorites::open(Some(path.clone()))?;
        first.toggle("channel-one")?;
        second.toggle("channel-two")?;
        first.toggle("channel-one")?;
        let saved = Favorites::open(Some(path))?;
        assert!(!saved.contains("channel-one"));
        assert!(saved.contains("channel-two"));
        Ok(())
    }
}
