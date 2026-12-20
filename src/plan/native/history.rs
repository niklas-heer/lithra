//! Number distinct outputs per profile, independently of the working recipe.
use super::{Error, Path, PathBuf, Store, fs, io};
use serde::{Deserialize, Serialize};
use std::io::Write;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    key: String,
    digest: String,
}

impl Entry {
    fn read(path: &Path) -> io::Result<Self> {
        let key = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::other("missing generation key"))?
            .to_owned();
        Ok(Self {
            key,
            digest: fs::read_to_string(path.with_file_name("digest"))?,
        })
    }
}

impl Store {
    fn records(&self, link: &Path) -> io::Result<Vec<Entry>> {
        let history = self.previous(link)?.with_extension("json");
        match fs::read(history) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    pub(super) fn record(&self, link: &Path, current: Option<&Path>, out: &Path) -> io::Result<()> {
        let mut entries = self.records(link)?;
        let before = entries.len();
        for path in current.into_iter().chain([out]) {
            let item = Entry::read(path)?;
            if let Some(old) = entries.iter().find(|e| e.key == item.key) {
                if old.digest != item.digest {
                    return Err(Error::other("generation digest changed"));
                }
            } else {
                entries.push(item);
            }
        }
        if entries.len() != before {
            let mut temp = tempfile::NamedTempFile::new_in(&self.root)?;
            temp.write_all(&serde_json::to_vec(&entries)?)?;
            temp.persist(self.previous(link)?.with_extension("json"))?;
        }
        Ok(())
    }

    fn checked_generation(&self, item: &Entry) -> io::Result<PathBuf> {
        if Path::new(&item.key).file_name() != Some(item.key.as_ref()) {
            return Err(Error::other("invalid generation key"));
        }
        let out = self.root.join("store").join(&item.key).join("out");
        self.verify(&out)?;
        if Entry::read(&out)?.digest != item.digest {
            return Err(Error::other("generation digest changed"));
        }
        Ok(out)
    }

    // Older stores have only two symlinks. Import those in chronological
    // order on first lookup so subsequent activations keep the same numbers.
    fn indexed(&self, link: &Path) -> io::Result<Vec<Entry>> {
        let entries = self.records(link)?;
        if !entries.is_empty() || !link.is_symlink() {
            return Ok(entries);
        }
        let current = fs::read_link(link)?;
        self.verify(&current)?;
        let previous = self.previous(link)?;
        let old = if previous.is_symlink() {
            let path = fs::read_link(previous)?;
            self.verify(&path)?;
            Some(path)
        } else {
            None
        };
        self.record(link, old.as_deref(), &current)?;
        self.records(link)
    }

    /// Return verified outputs in order of first selection for this profile.
    ///
    /// # Errors
    /// Rejects damaged entries and malformed history.
    pub fn history(&self, link: &Path) -> io::Result<Vec<PathBuf>> {
        self.indexed(link)?
            .iter()
            .map(|e| self.checked_generation(e))
            .collect()
    }

    /// Verify a numbered output, or resolve the active one when no number is given.
    ///
    /// # Errors
    /// Rejects unknown generations and damaged outputs.
    pub fn generation(&self, link: &Path, number: Option<usize>) -> io::Result<PathBuf> {
        if let Some(n) = number {
            let entries = self.indexed(link)?;
            let item = n
                .checked_sub(1)
                .and_then(|index| entries.get(index))
                .ok_or_else(|| Error::other(format!("unknown generation {n}")))?;
            self.checked_generation(item)
        } else {
            let out = fs::read_link(link)?;
            self.verify(&out)?;
            Ok(out)
        }
    }

    /// Activate a previously selected output without evaluating or building a recipe.
    ///
    /// # Errors
    /// Rejects unknown generations, corrupt entries and unmanaged profiles.
    pub fn rollback_to(&self, link: &Path, number: usize) -> io::Result<PathBuf> {
        self.check_destination(link)?;
        let out = self.generation(link, Some(number))?;
        self.switch(link, &out)?;
        Ok(out)
    }
}
