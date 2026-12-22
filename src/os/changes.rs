//! Merge evaluated values, never rewrite the author's Morrow functions.
use lithra::os::{Lock, Service, System};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Error, Write},
    path::{Path, PathBuf},
};

fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut dst = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| Error::other("missing parent"))?,
    )?;
    dst.write_all(bytes)?;
    dst.persist_noclobber(path)?;
    Ok(())
}

/// Resolve a recipe's directory, treating a bare file name as the current directory.
fn directory(path: &Path) -> io::Result<PathBuf> {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
    .canonicalize()
}

pub(super) fn fork(path: &Path, sys: &System, to: &Path) -> io::Result<()> {
    let base = to.with_extension("base");
    let lock = to.with_extension("lock");
    if to.extension().is_none_or(|ext| ext != "mr") || [to, &base, &lock].iter().any(|p| p.exists())
    {
        return Err(Error::other(format!(
            "choose an unused .mr name. {} or its .base or .lock file exists",
            to.display()
        )));
    }
    let moved = directory(path)? != directory(to)?;
    if moved && !sys.sources.is_empty() {
        return Err(Error::other(format!(
            "create the fork beside {}. Its sources use paths in that directory",
            path.display()
        )));
    }
    let source = fs::read(path)?;
    let parent = path.with_extension("lock");
    let mut created = Vec::new();
    let mut add = |file: &Path, bytes: &[u8]| {
        save(file, bytes)?;
        created.push(file.to_path_buf());
        Ok::<_, Error>(())
    };
    let result = (|| {
        if parent.try_exists()? {
            add(&lock, &fs::read(&parent)?)?;
        }
        add(&base, &source)?;
        add(to, &source)?;
        // Generated modules do not follow a fork into another directory.
        if moved && System::read(to)? != *sys {
            return Err(Error::other(
                "the fork evaluates differently in that directory",
            ));
        }
        Ok(())
    })();
    if let Err(e) = result {
        for file in created {
            fs::remove_file(file)?;
        }
        return Err(e);
    }
    println!(
        "Created {0}. Edit it, then run lithra os preview {0}.",
        to.display()
    );
    Ok(())
}

pub(super) fn discard(recipe: &Path) -> io::Result<()> {
    let base = recipe.with_extension("base");
    let lock = recipe.with_extension("lock");
    if recipe.extension().is_none_or(|ext| ext != "mr") || base.symlink_metadata().is_err() {
        return Err(Error::other(format!(
            "{} is not a fork. discard only removes recipes created by lithra os fork",
            recipe.display()
        )));
    }
    let mut files = Vec::new();
    // The base marks a fork, so remove it last. An interrupted discard can run again.
    for path in [&lock, recipe, &base] {
        match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => files.push(path),
            Ok(_) => {
                return Err(Error::other(format!(
                    "refusing to remove {}. Expected a regular file",
                    path.display()
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    if files.contains(&lock.as_path()) && !Lock::owns(&fs::read(&lock)?) {
        return Err(Error::other(format!(
            "refusing to remove unrelated {}",
            lock.display()
        )));
    }
    for path in files {
        fs::remove_file(path)?;
        println!("Removed {}", path.display());
    }
    println!("Saved images and boot profiles are unchanged.");
    Ok(())
}

/// Collect every conflict so people can resolve them in one pass.
#[derive(Default)]
struct Conflicts(Vec<(String, [String; 3])>);

impl Conflicts {
    fn pick<T: PartialEq + Clone + Serialize>(
        &mut self,
        field: &str,
        base: &T,
        a: &T,
        b: &T,
    ) -> io::Result<T> {
        if a == base {
            return Ok(b.clone());
        }
        if b != base && a != b {
            let mut values = [String::new(), String::new(), String::new()];
            for (text, value) in values.iter_mut().zip([base, a, b]) {
                *text = serde_json::to_string(value)?;
            }
            self.0.push((field.into(), values));
        }
        Ok(a.clone())
    }

    fn finish(self, ours: &Path, theirs: &Path) -> io::Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut text = String::new();
        for (field, [base, a, b]) in self.0 {
            writeln!(
                text,
                "merge conflict in {field}\n  fork point: {base}\n  {}: {a}\n  {}: {b}",
                ours.display(),
                theirs.display()
            )
            .map_err(Error::other)?;
        }
        text.push_str("Choose the same value in both recipes, then merge again");
        Err(Error::other(text))
    }
}

fn membership(base: &[String], a: &[String], b: &[String]) -> Vec<String> {
    let mut names = BTreeSet::new();
    a.iter()
        .chain(b)
        .filter(|v| names.insert(*v) && (!base.contains(v) || (a.contains(v) && b.contains(v))))
        .cloned()
        .collect()
}

fn services(sys: &System) -> BTreeMap<&str, &Service> {
    sys.services.iter().map(|s| (s.name.as_str(), s)).collect()
}

fn combine(base: &System, a: &System, b: &System, conflicts: &mut Conflicts) -> io::Result<System> {
    let (old, left, right) = (services(base), services(a), services(b));
    let mut merged = Vec::new();
    let order = |s: &System| {
        s.services
            .iter()
            .map(|svc| svc.name.clone())
            .collect::<Vec<_>>()
    };
    let (first, second) = if order(a) == order(base) {
        (b, a)
    } else {
        (a, b)
    };
    conflicts.pick("service order", &order(base), &order(a), &order(b))?;
    let mut seen = BTreeSet::new();
    for svc in first.services.iter().chain(&second.services) {
        let key = svc.name.as_str();
        if seen.insert(key)
            && let Some(service) = conflicts.pick(
                &format!("service {key}"),
                &old.get(key),
                &left.get(key),
                &right.get(key),
            )?
        {
            merged.push((*service).clone());
        }
    }
    macro_rules! field {
        ($k:ident) => {
            conflicts.pick(stringify!($k), &base.$k, &a.$k, &b.$k)?
        };
    }
    Ok(System {
        hostname: field!(hostname),
        packages: membership(&base.packages, &a.packages, &b.packages),
        users: membership(&base.users, &a.users, &b.users),
        sources: membership(&base.sources, &a.sources, &b.sources),
        services: merged,
        checks: field!(checks),
        build: field!(build),
        network: field!(network),
        memory: field!(memory),
        cpus: field!(cpus),
        desktop: field!(desktop),
    })
}

fn render(sys: &System) -> io::Result<String> {
    let mut text = String::from(
        "import lithra\n\npub pure fn system() -> lithra.System {\n    lithra.System(\n",
    );
    let value = serde_json::to_value(sys)?;
    for (field, val) in value
        .as_object()
        .ok_or_else(|| Error::other("invalid system"))?
    {
        if val.as_array().is_some_and(Vec::is_empty) {
            continue;
        }
        write!(text, "        {field}: ").map_err(Error::other)?;
        if field == "services" {
            text.push_str("[\n");
            for svc in &sys.services {
                writeln!(
                    text,
                    "            lithra.Service(name: {}, user: {}, run: {}, ready: {}, retries: {}),",
                    serde_json::to_string(&svc.name)?,
                    serde_json::to_string(&svc.user)?,
                    serde_json::to_string(&svc.run)?,
                    serde_json::to_string(&svc.ready)?, svc.retries
                )
                .map_err(Error::other)?;
            }
            text.push_str("        ]");
        } else {
            text.push_str(&val.to_string());
        }
        text.push_str(",\n");
    }
    text.push_str("    )\n}\n");
    Ok(text)
}

pub(super) fn merge(file: &Path, ours: &System, branch: &Path, output: &Path) -> io::Result<()> {
    let base = branch.with_extension("base");
    if !base.is_file() {
        return Err(Error::other(format!(
            "missing {}. merge needs a recipe created by lithra os fork",
            base.display()
        )));
    }
    if output.extension().is_none_or(|ext| ext != "mr")
        || output.try_exists()?
        || output.with_extension("lock").try_exists()?
    {
        return Err(Error::other(format!(
            "choose a fresh .mr output without a lock. {} is not available",
            output.display()
        )));
    }
    let mut conflicts = Conflicts::default();
    let sys = combine(
        &System::read(&base)?,
        ours,
        &System::read(branch)?,
        &mut conflicts,
    )?;
    conflicts.finish(file, branch)?;
    // With edits on one side only, keep that author's functions and comments.
    let origin = fs::read(&base)?;
    let (left, right) = (fs::read(file)?, fs::read(branch)?);
    let untouched = if left == origin {
        Some(right)
    } else if right == origin {
        Some(left)
    } else {
        None
    };
    let mut tmp = None;
    for source in untouched.into_iter().chain([render(&sys)?.into_bytes()]) {
        let mut candidate = tempfile::NamedTempFile::new_in(
            output
                .parent()
                .ok_or_else(|| Error::other("missing parent"))?,
        )?;
        candidate.write_all(&source)?;
        if System::read(candidate.path()).is_ok_and(|read| read == sys) {
            tmp = Some(candidate);
            break;
        }
    }
    tmp.ok_or_else(|| Error::other("merged values changed during serialization"))?
        .persist_noclobber(output)?;
    println!(
        "Saved {0}. Review it, then run lithra os preview {0}.\nLock it with lithra os lock {0} before an offline build.",
        output.display()
    );
    Ok(())
}

pub(super) fn diff(file: &Path, a: &System, branch: &Path) -> io::Result<()> {
    let b = System::read(branch)?;
    let locks = Lock::read(file, a).ok().zip(Lock::read(branch, &b).ok());
    between(a, &b, locks.as_ref().map(|(x, y)| (x, y)))
}

fn list(kind: &str, old: &[String], new: &[String]) {
    // Name edits one by one. A changed order alone has no added or removed items.
    let removed: Vec<_> = old.iter().filter(|v| !new.contains(v)).collect();
    let added: Vec<_> = new.iter().filter(|v| !old.contains(v)).collect();
    for item in &removed {
        println!("- {kind} {item}");
    }
    for item in &added {
        println!("+ {kind} {item}");
    }
    if removed.is_empty() && added.is_empty() {
        println!("~ {kind} order");
    }
}

fn service_changes(a: &System, b: &System) -> io::Result<()> {
    let (left, right) = (services(a), services(b));
    let names: BTreeSet<_> = left.keys().chain(right.keys()).collect();
    for name in names {
        match (left.get(name), right.get(name)) {
            (None, Some(_)) => println!("+ service {name}"),
            (Some(_), None) => println!("- service {name}"),
            (Some(x), Some(y)) if x != y => {
                println!("~ service {name}");
                let (old, new) = (serde_json::to_value(x)?, serde_json::to_value(y)?);
                for (key, before) in old.as_object().into_iter().flatten() {
                    if let Some(after) = new.get(key)
                        && before != after
                    {
                        println!("    {key}  {before} -> {after}");
                    }
                }
            }
            _ => {}
        }
    }
    if left == right {
        println!("~ service order");
    }
    Ok(())
}

pub fn between(a: &System, b: &System, locks: Option<(&Lock, &Lock)>) -> io::Result<()> {
    let old = serde_json::to_value(a)?;
    let new = serde_json::to_value(b)?;
    if a == b {
        println!("No configuration changes.");
    }
    for (key, before) in old
        .as_object()
        .ok_or_else(|| Error::other("invalid system"))?
    {
        if let Some(after) = new.get(key)
            && before != after
        {
            match key.as_str() {
                "services" => service_changes(a, b)?,
                "packages" => list("package", &a.packages, &b.packages),
                "users" => list("user", &a.users, &b.users),
                "sources" => list("source", &a.sources, &b.sources),
                "checks" => list("check", &a.checks, &b.checks),
                "build" => list("build step", &a.build, &b.build),
                _ => println!("~ {key}  {before} -> {after}"),
            }
        }
    }
    if let Some((left, right)) = locks {
        let mut bytes = 0u64;
        for pin in &left.packages {
            if !right.packages.iter().any(|p| p.name == pin.name) {
                println!("- pin {} {}", pin.name, pin.version);
            }
        }
        for pin in &right.packages {
            match left.packages.iter().find(|p| p.name == pin.name) {
                None => println!("+ pin {} {}", pin.name, pin.version),
                Some(old) if pin.sha256 != old.sha256 => {
                    println!("~ pin {} {} -> {}", pin.name, old.version, pin.version);
                }
                _ => continue,
            }
            bytes = bytes.saturating_add(pin.bytes);
        }
        println!("{bytes} bytes in new or changed archives");
    } else {
        println!("Lock both systems to compare archive sizes.");
    }
    Ok(())
}

const BINDINGS: &str =
    "// Package names from the Lithra catalog. Regenerate with lithra os bindings.\n";

/// Recognize a module that holds only generated functions, including earlier formats.
fn generated(text: &str) -> bool {
    text.starts_with("// Package names from ")
        && text.lines().all(|line| {
            line.is_empty()
                || line.starts_with("//")
                || (line.starts_with("pub pure fn pkg_") && line.ends_with("\" }"))
        })
}

pub(super) fn bindings(path: &Path) -> io::Result<()> {
    if !path.is_file() {
        return Err(Error::other(format!("{}: no such recipe", path.display())));
    }
    let mut source = String::from(BINDINGS);
    let mut seen = BTreeSet::new();
    for pkg in lithra::os::available()? {
        let ident = format!("pkg_{}", pkg.name.replace(['+', '-', '.'], "_"));
        if !seen.insert(ident.clone()) {
            return Err(Error::other(format!("ambiguous binding {ident}")));
        }
        writeln!(
            source,
            "/// {} {}. {}.\npub pure fn {ident}() -> String {{ \"{}\" }}",
            pkg.name, pkg.version, pkg.summary, pkg.name
        )
        .map_err(Error::other)?;
    }
    let file = path.with_file_name("pkgs.mr");
    if !file.try_exists()? {
        save(&file, source.as_bytes())?;
    } else if generated(&fs::read_to_string(&file)?) {
        replace(&file, source.as_bytes())?;
    } else {
        return Err(Error::other(format!(
            "{} has your own code. Move it aside to generate package functions",
            file.display()
        )));
    }
    editor(path)?;
    println!(
        "Wrote {}. Import pkgs to use these functions.",
        file.display()
    );
    Ok(())
}

fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| Error::other("missing project directory"))?,
    )?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

/// SHA-256 of schemas from earlier releases, which are safe to replace.
const OLD_SCHEMAS: &[&str] = &[
    "13d5659743345b3a8725438557a87fcdd47830806be258ac4db1bca4e6a7ac2f",
    "b4a54f5a4259b8efccce0de1b3f8ea077f4ac49dd7565229979ca8866704b778",
];

fn old_schema(text: &str) -> io::Result<bool> {
    let mut hash = String::new();
    for byte in Sha256::digest(text.as_bytes()) {
        write!(hash, "{byte:02x}").map_err(Error::other)?;
    }
    Ok(OLD_SCHEMAS.contains(&hash.as_str()))
}

pub(super) fn editor(path: &Path) -> io::Result<()> {
    let manifest = path.with_file_name("morrow.toml");
    let schema = path.with_file_name("lithra.mr");
    if schema.try_exists()? {
        let current = fs::read_to_string(&schema)?;
        if old_schema(&current)? {
            replace(&schema, lithra::os::SCHEMA.as_bytes())?;
        } else if current != lithra::os::SCHEMA {
            return Err(Error::other("unrelated lithra.mr exists"));
        }
    } else {
        save(&schema, lithra::os::SCHEMA.as_bytes())?;
    }
    let base = "[libs]\nlithra = \"lithra.mr\"\n";
    let mut desired = base.to_owned();
    if path.with_file_name("pkgs.mr").is_file() {
        desired.push_str("pkgs = \"pkgs.mr\"\n");
    }
    if !manifest.try_exists()? {
        return save(&manifest, desired.as_bytes());
    }
    {
        let current = fs::read_to_string(&manifest)?;
        if current == base && current != desired {
            replace(&manifest, desired.as_bytes())?;
        } else if current != desired {
            eprintln!(
                "Preserved your morrow.toml. Check the [libs] entries for the generated modules."
            );
        }
    }
    Ok(())
}
