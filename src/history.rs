use crate::read_plan;
use clap::Args;
use lithra::{
    Store,
    os::{Lock, System},
};
use std::{
    fs,
    io::{self, Error},
    path::{Path, PathBuf},
};

/// Generation numbers are scoped to a profile.
#[derive(Args)]
pub struct Generations {
    /// Earlier generation number from history.
    from: usize,
    /// Compare with this generation. Defaults to the active one.
    to: Option<usize>,
}

fn read_system(dir: &Path) -> io::Result<(System, Lock)> {
    let sys = serde_json::from_slice(&fs::read(dir.join("system.json"))?)?;
    let lock = serde_json::from_slice(&fs::read(dir.join("system.lock"))?)?;
    Ok((sys, lock))
}

impl Generations {
    fn paths(&self, store: &Store, link: &Path) -> io::Result<(PathBuf, PathBuf)> {
        Ok((
            store.generation(link, Some(self.from))?,
            store.generation(link, self.to)?,
        ))
    }

    pub fn native(&self, store: &Store, link: &Path) -> io::Result<()> {
        let (a, b) = self.paths(store, link)?;
        let plan =
            |dir: &Path| read_plan(&dir.join("share/lithra/plan.json")).map_err(Error::other);
        println!("{}", plan(&a)?.diff(&plan(&b)?));
        Ok(())
    }

    pub fn system(&self, store: &Store, link: &Path) -> io::Result<()> {
        let (a, b) = self.paths(store, link)?;
        let (before, left) = read_system(&a)?;
        let (after, right) = read_system(&b)?;
        crate::os::changes::between(&before, &after, Some((&left, &right)))?;
        if a != b && before == after {
            println!("~ build inputs or builder changed");
        }
        Ok(())
    }
}

pub fn list(store: &Store, link: &Path) -> io::Result<()> {
    let active = fs::read_link(link).ok();
    let entries = store.history(link)?;
    if entries.is_empty() {
        println!("No generations recorded for {}", link.display());
    }
    for (number, dir) in (1..).zip(entries) {
        let mark = if active.as_ref() == Some(&dir) {
            "*"
        } else {
            " "
        };
        let key = dir
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::other("missing generation key"))?;
        let title = if dir.join("system.json").is_file() {
            let (sys, _) = read_system(&dir)?;
            format!("{}  [{}]", sys.hostname, sys.packages.join(", "))
        } else {
            let plan = read_plan(&dir.join("share/lithra/plan.json")).map_err(Error::other)?;
            plan.tree().lines().next().unwrap_or_default().to_owned()
        };
        println!("{mark} {number}  {title}  {key}");
    }
    Ok(())
}
