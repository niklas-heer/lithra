//! Merge evaluated values, never rewrite the author's Morrow functions.
use lithra::os::{Lock, Service, System};
use std::fmt::Write as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Error, Write},
    path::Path,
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

pub(super) fn fork(path: &Path, to: &Path) -> io::Result<()> {
    let base = to.with_extension("base");
    let lock = to.with_extension("lock");
    if to.extension().is_none_or(|ext| ext != "mr") || [to, &base, &lock].iter().any(|p| p.exists())
    {
        return Err(Error::other("choose an unused .mr name"));
    }
    let source = fs::read(path)?;
    let parent = path.with_extension("lock");
    if parent.try_exists()? {
        save(&lock, &fs::read(parent)?)?;
    }
    save(&base, &source)?;
    save(to, &source)
}

fn changed<T: PartialEq + Clone>(field: &str, base: &T, a: &T, b: &T) -> io::Result<T> {
    if a == base {
        Ok(b.clone())
    } else if b == base || a == b {
        Ok(a.clone())
    } else {
        Err(Error::other(format!("merge conflict in {field}")))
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

fn combine(base: &System, a: &System, b: &System) -> io::Result<System> {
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
    } else if order(b) == order(base) || order(a) == order(b) {
        (a, b)
    } else {
        return Err(Error::other("merge conflict in service order"));
    };
    let mut seen = BTreeSet::new();
    for svc in first.services.iter().chain(&second.services) {
        let key = svc.name.as_str();
        if seen.insert(key)
            && let Some(service) = changed(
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
            changed(stringify!($k), &base.$k, &a.$k, &b.$k)?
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

pub(super) fn merge(ours: &System, branch: &Path, output: &Path) -> io::Result<()> {
    let theirs = System::read(branch)?;
    let sys = combine(
        &System::read(&branch.with_extension("base"))?,
        ours,
        &theirs,
    )?;
    if output.extension().is_none_or(|ext| ext != "mr")
        || output.with_extension("lock").try_exists()?
    {
        return Err(Error::other("choose a fresh .mr output without a lock"));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(
        output
            .parent()
            .ok_or_else(|| Error::other("missing parent"))?,
    )?;
    tmp.write_all(render(&sys)?.as_bytes())?;
    if System::read(tmp.path())? != sys {
        return Err(Error::other("merged values changed during serialization"));
    }
    tmp.persist_noclobber(output)?;
    println!(
        "Saved {}. Review it and run lithra os -f {} lock.",
        output.display(),
        output.display()
    );
    Ok(())
}

pub(super) fn diff(file: &Path, a: &System, branch: &Path) -> io::Result<()> {
    let b = System::read(branch)?;
    let locks = Lock::read(file, a).ok().zip(Lock::read(branch, &b).ok());
    between(a, &b, locks.as_ref().map(|(x, y)| (x, y)))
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
            if key == "services" {
                let (left_services, right_services) = (services(a), services(b));
                let mut seen = BTreeSet::new();
                for name in left_services
                    .keys()
                    .chain(right_services.keys())
                    .filter(|name| seen.insert(*name))
                {
                    match (left_services.get(name), right_services.get(name)) {
                        (None, Some(_)) => println!("+ service {name}"),
                        (Some(_), None) => println!("- service {name}"),
                        (x, y) if x != y => println!("~ service {name}"),
                        _ => {}
                    }
                }
                if left_services == right_services {
                    println!("~ service order");
                }
            } else {
                println!("~ {key}  {before} -> {after}");
            }
        }
    }
    if let Some((left, right)) = locks {
        let mut bytes = 0u64;
        for pin in &left.packages {
            if !right.packages.iter().any(|p| p.name == pin.name) {
                println!("- {} {}", pin.name, pin.version);
            }
        }
        for pin in &right.packages {
            match left.packages.iter().find(|p| p.name == pin.name) {
                None => println!("+ {} {}", pin.name, pin.version),
                Some(old) if pin.sha256 != old.sha256 => {
                    println!("~ {} {} -> {}", pin.name, old.version, pin.version);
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

pub(super) fn bindings(path: &Path, lock: &Lock) -> io::Result<()> {
    let mut source =
        String::from("// Package names from a Lithra lock. Versions are resolved by the lock.\n");
    let mut seen = BTreeSet::new();
    for pin in lock.requested() {
        let ident = format!("pkg_{}", pin.name.replace(['+', '-', '.'], "_"));
        if !seen.insert(ident.clone()) {
            return Err(Error::other(format!("ambiguous binding {ident}")));
        }
        writeln!(
            source,
            "/// {} {}\npub pure fn {ident}() -> String {{ \"{}\" }}",
            pin.name, pin.version, pin.name
        )
        .map_err(Error::other)?;
    }
    let file = path.with_file_name("pkgs.mr");
    save(&file, source.as_bytes())?;
    editor(path)?;
    println!(
        "Created {}. Import pkgs to use these functions.",
        file.display()
    );
    Ok(())
}

pub(super) fn editor(path: &Path) -> io::Result<()> {
    let manifest = path.with_file_name("morrow.toml");
    let schema = path.with_file_name("lithra.mr");
    if !schema.try_exists()? {
        save(&schema, lithra::os::SCHEMA.as_bytes())?;
    } else if fs::read_to_string(&schema)? != lithra::os::SCHEMA {
        return Err(Error::other("unrelated lithra.mr exists"));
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
            let mut tmp = tempfile::NamedTempFile::new_in(
                path.parent()
                    .ok_or_else(|| Error::other("missing project directory"))?,
            )?;
            tmp.write_all(desired.as_bytes())?;
            tmp.persist(&manifest)?;
        } else if current != desired {
            eprintln!(
                "Preserved your morrow.toml. Check the [libs] entries for the generated modules."
            );
        }
    }
    Ok(())
}
