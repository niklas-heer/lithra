//! A directory of recipes with a checksummed index and every published revision.
use super::recipe::{Root, Snapshot, description};
use crate::migrate::{create, valid_name};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use lithra::Plan;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    env::consts::{ARCH, OS},
    fmt::Write as _,
    fs::{self, File},
    io::Write as _,
    path::{Path, PathBuf},
};

const INDEX: &str = "registry.json";
const LOCK: &str = ".lock";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Index {
    format: u32,
    packages: BTreeMap<String, Entry>,
}

/// One package. The last release is the one in NAME.mr.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    description: String,
    releases: Vec<Release>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Release {
    version: String,
    build: String,
    /// Hash of the recipe text.
    recipe: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<Source>,
    dependencies: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    url: String,
    sha256: String,
}

pub struct Registry {
    root: PathBuf,
    index: Index,
    /// Held until the registry is dropped.
    lock: Option<File>,
}

fn hash(text: &str) -> String {
    format!("sha256-{}", STANDARD.encode(Sha256::digest(text)))
}

/// File name for one recipe revision. Versions come from recipes, so keep them out of paths.
fn revision(version: &str, text: &str) -> Result<String, String> {
    let safe = version.starts_with(|c: char| c.is_ascii_alphanumeric())
        && version.len() <= 64
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'));
    if !safe {
        return Err(format!("cannot publish version {version:?}"));
    }
    let mut name = format!("{version}-");
    for byte in Sha256::digest(text).iter().take(6) {
        let _ = write!(name, "{byte:02x}");
    }
    Ok(name)
}

/// Create a file, or accept one that already holds the same text.
fn keep(path: &Path, text: &str) -> Result<(), String> {
    if path.symlink_metadata().is_err() {
        return create(path, text);
    }
    match fs::read_to_string(path) {
        Ok(old) if old == text => Ok(()),
        _ => Err(format!("{} has unexpected contents", path.display())),
    }
}

fn overwrite(path: &Path, text: &str) -> Result<(), String> {
    let context = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))
        .tempfile_in(dir)
        .map_err(|e| context(&e))?;
    temp.write_all(text.as_bytes()).map_err(|e| context(&e))?;
    temp.persist(path).map(drop).map_err(|e| context(&e.error))
}

impl Entry {
    pub fn line(&self, name: &str) -> String {
        let current = self.releases.last();
        let (version, build) = current.map_or(("", ""), |r| (&r.version, &r.build));
        let line = format!("{name} {version}  [{}]", build.to_lowercase());
        if self.description.is_empty() {
            line
        } else {
            format!("{line}  {}", self.description)
        }
    }
}

impl Registry {
    /// Open an existing registry for reading.
    pub fn read(root: &Path) -> Result<Self, String> {
        let file = root.join(INDEX);
        let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let index: Index =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        let valid = index
            .packages
            .iter()
            .all(|(name, entry)| valid_name(name) && !entry.releases.is_empty());
        if index.format != 1 || !valid {
            return Err(format!("{}: unsupported or damaged index", file.display()));
        }
        Ok(Self {
            root: root.into(),
            index,
            lock: None,
        })
    }

    /// Lock a registry for writing, or start one in a new or empty directory.
    pub fn open(root: &Path) -> Result<Self, String> {
        let context = |e: std::io::Error| format!("{}: {e}", root.display());
        fs::create_dir_all(root).map_err(context)?;
        if !root.join(INDEX).exists() {
            for entry in fs::read_dir(root).map_err(context)? {
                if entry.map_err(context)?.file_name() != LOCK {
                    return Err(format!(
                        "{} is not empty and has no {INDEX}",
                        root.display()
                    ));
                }
            }
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join(LOCK))
            .map_err(context)?;
        lock.lock().map_err(context)?;
        // Look again now that no other writer can create the index.
        let mut registry = if root.join(INDEX).exists() {
            Self::read(root)?
        } else {
            Self {
                root: root.into(),
                index: Index {
                    format: 1,
                    packages: BTreeMap::new(),
                },
                lock: None,
            }
        };
        registry.lock = Some(lock);
        Ok(registry)
    }

    fn recipe(&self, name: &str) -> PathBuf {
        self.root.join(format!("{name}.mr"))
    }

    /// Compare every current recipe with the index. Return their texts.
    ///
    /// An interrupted publish can leave a new recipe beside an old index, so the caller
    /// may name the texts it is about to publish.
    pub fn verify(&self, incoming: &[(Root, String)]) -> Result<Vec<(String, String)>, String> {
        let mut texts = Vec::new();
        for (name, entry) in &self.index.packages {
            let file = self.recipe(name);
            let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let expected = entry.releases.last().map(|release| &release.recipe);
            let resumed = incoming
                .iter()
                .any(|(package, new)| package.name == *name && *new == text);
            if !resumed && expected != Some(&hash(&text)) {
                return Err(format!(
                    "{} does not match {INDEX}. Restore it from versions/{name}",
                    file.display()
                ));
            }
            texts.push((name.clone(), text));
        }
        Ok(texts)
    }

    pub fn search(&self, query: &str) -> BTreeMap<&str, &Entry> {
        let query = query.to_lowercase();
        self.index
            .packages
            .iter()
            .filter(|(name, entry)| {
                name.to_lowercase().contains(&query)
                    || entry.description.to_lowercase().contains(&query)
            })
            .map(|(name, entry)| (name.as_str(), entry))
            .collect()
    }

    /// Add tested recipes and return a label for each one that changed.
    pub fn publish(
        &mut self,
        name: &str,
        tested: &Plan,
        incoming: &[(Root, String)],
        receipt: &str,
        revise: bool,
    ) -> Result<Vec<String>, String> {
        let next = Snapshot::empty()?;
        for (name, text) in self.verify(incoming)? {
            next.write(&name, &text)?;
        }
        let mut changes = Vec::new();
        for (package, text) in incoming {
            next.write(&package.name, text)?;
            if self.stage(package, text, revise)? {
                changes.push((package, text));
            }
        }
        // The registry must produce the plan that was tested, using only its own recipes.
        let published = next.resolve(name).map_err(|e| {
            format!("{e}. Publish its dependencies first or pass --with-dependencies")
        })?;
        if published != *tested {
            return Err(format!(
                "the registry has different dependencies for {name}:\n{}\nPublish them first or pass --with-dependencies",
                published.diff(tested)
            ));
        }
        for other in self.index.packages.keys() {
            next.resolve(other)
                .map_err(|e| format!("this change breaks {other}: {e}"))?;
        }

        for (package, text) in incoming {
            let dir = self.root.join("versions").join(&package.name);
            fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let revision = revision(&package.version, text)?;
            keep(&dir.join(format!("{revision}.mr")), text)?;
            if package.name == name {
                let evidence = dir.join(format!("{revision}-{OS}-{ARCH}.receipt.json"));
                // Keep the first receipt for a platform. Another SDK can hash differently.
                if evidence.symlink_metadata().is_err() {
                    create(&evidence, &format!("{receipt}\n"))?;
                }
            }
        }
        for (package, text) in &changes {
            overwrite(&self.recipe(&package.name), text)?;
        }
        if !changes.is_empty() {
            // The index goes last, so it never describes a missing recipe.
            let index = serde_json::to_string_pretty(&self.index).map_err(|e| e.to_string())?;
            overwrite(&self.root.join(INDEX), &format!("{index}\n"))?;
        }
        Ok(changes
            .iter()
            .map(|(package, _)| format!("{} {}", package.name, package.version))
            .collect())
    }

    /// Record a release in memory. Return false when it is already current.
    fn stage(&mut self, package: &Root, text: &str, revise: bool) -> Result<bool, String> {
        let recipe = hash(text);
        let entry = self
            .index
            .packages
            .entry(package.name.clone())
            .or_insert_with(|| Entry {
                description: String::new(),
                releases: Vec::new(),
            });
        if entry.releases.last().is_some_and(|r| r.recipe == recipe) {
            return Ok(false);
        }
        let known = entry.releases.iter().any(|r| r.recipe == recipe);
        let taken = entry.releases.iter().any(|r| r.version == package.version);
        if taken && !known && !revise {
            return Err(format!(
                "{} {} is already published with another recipe. Change the version or pass --revise",
                package.name, package.version
            ));
        }
        entry.description = description(text);
        entry.releases.push(Release {
            version: package.version.clone(),
            build: package.method().into(),
            recipe,
            source: package.pin().ok().map(|(url, sha256)| Source {
                url: url.into(),
                sha256: sha256.into(),
            }),
            dependencies: package.dependencies.clone(),
        });
        Ok(true)
    }
}
