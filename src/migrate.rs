//! Convert the static parts of a Nix development shell to dev.mr.
mod nix;
mod shell;

use clap::Args;
use lithra::Dev;
use shell::{Contents, Note, Reader, Shell};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

const MAX_SOURCE: usize = 256 * 1024;

/// Names that differ between nixpkgs and the bundled catalog, or match it exactly.
/// The bundled toolbox, system and forge recipes have no nixpkgs equivalent.
const NAMES: &[(&str, &str)] = &[
    ("bash", "bash"),
    ("bashInteractive", "bash"),
    ("bat", "bat"),
    ("fd", "fd"),
    ("fzf", "fzf"),
    ("gawk", "gawk"),
    ("gnugrep", "grep"),
    ("gnumake", "make"),
    ("gnused", "sed"),
    ("gnutar", "tar"),
    ("gzip", "gzip"),
    ("jq", "jq"),
    ("oniguruma", "oniguruma"),
    ("pcre2", "pcre2"),
    ("ripgrep", "ripgrep"),
    ("rsync", "rsync"),
    ("sqlite", "sqlite3"),
    ("sqlite-interactive", "sqlite3"),
];
const LIBRARIES: &[&str] = &["oniguruma", "pcre2"];

#[derive(Args)]
#[command(after_help = "Lithra reads the file as text. It never runs Nix or project code.")]
pub struct Migrate {
    /// The flake.nix or shell.nix to read.
    #[arg(default_value = "flake.nix")]
    file: PathBuf,
    /// New project file. Existing files are never replaced.
    #[arg(
        short,
        long,
        default_value = "dev.mr",
        default_value_if("guest", "true", "system.mr")
    )]
    output: PathBuf,
    /// Convert package selections into a bootable system.mr for x86-64 Linux.
    #[arg(long, conflicts_with = "recipes")]
    guest: bool,
    /// Development shell to convert. A file with a single shell needs no name.
    #[arg(long)]
    shell: Option<String>,
    /// Nix system used for platform conditions, such as x86_64-linux.
    #[arg(long)]
    system: Option<String>,
    /// Match packages against a directory of NAME.mr files instead of the bundled recipes.
    #[arg(long)]
    recipes: Option<PathBuf>,
    /// Print the converted file without writing it.
    #[arg(long)]
    dry_run: bool,
    /// Fail without writing if anything needs manual work.
    #[arg(long)]
    strict: bool,
}

/// Write a Morrow string literal.
pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Package and task names share these rules with Lithra's resolver.
pub fn valid_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

/// Create a file with this content, or fail if the path already exists.
pub fn create(path: &Path, text: &str) -> Result<(), String> {
    let context = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))
        .tempfile_in(dir)
        .map_err(|e| context(&e))?;
    file.write_all(text.as_bytes()).map_err(|e| context(&e))?;
    file.persist_noclobber(path)
        .map(drop)
        .map_err(|e| context(&e.error))
}

fn host_system() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    format!("{}-{os}", std::env::consts::ARCH)
}

struct Converted {
    packages: Vec<String>,
    tasks: Vec<(String, String)>,
    manual: Vec<Note>,
}

fn select<'a, 'b>(
    shells: &'b [Shell<'a>],
    name: Option<&str>,
    system: &str,
) -> Result<&'b Shell<'a>, String> {
    let usable: Vec<_> = shells
        .iter()
        .filter(|shell| shell.system.as_deref().is_none_or(|s| s == system))
        .collect();
    let mut names: Vec<_> = usable.iter().map(|shell| shell.name.as_str()).collect();
    names.dedup();
    if names.is_empty() {
        return Err(format!(
            "no development shell for {system}. Choose another with --system"
        ));
    }
    let wanted = match (name, names.as_slice()) {
        (Some(name), _) => name,
        (None, [only]) => only,
        (None, _) => "default",
    };
    let mut found = usable.iter().filter(|shell| shell.name == wanted);
    let Some(shell) = found.next() else {
        return Err(format!(
            "no shell named {wanted:?}. Choose one with --shell: {}",
            names.join(", ")
        ));
    };
    if found.next().is_some() {
        return Err(format!(
            "{wanted:?} has more than one possible definition. Convert it by hand"
        ));
    }
    Ok(shell)
}

/// Match a nixpkgs attribute with a recipe, ignoring selected outputs such as openssl.dev.
fn recipe<'a>(attribute: &'a str, recipes: Option<&Path>) -> Option<&'a str> {
    let name = match attribute.rsplit_once('.') {
        Some((name, "bin" | "dev" | "lib" | "man" | "out")) => name,
        _ => attribute,
    };
    let known = NAMES
        .iter()
        .find(|(nix, _)| *nix == name)
        .map(|(_, lithra)| *lithra);
    let Some(dir) = recipes else { return known };
    let exists = |name: &&str| valid_name(name) && dir.join(format!("{name}.mr")).is_file();
    Some(name).filter(exists).or_else(|| known.filter(exists))
}

fn guest_shell(contents: Contents) -> Result<Converted, String> {
    let catalog = lithra::os::available().map_err(|e| e.to_string())?;
    let mut manual = contents.manual;
    let mut packages = Vec::new();
    for Note { line, text } in contents.packages {
        let name = recipe(&text, None).unwrap_or(&text);
        if catalog.iter().any(|p| p.name == name) {
            if !packages.iter().any(|p| p == name) {
                packages.push(name.to_owned());
            }
        } else {
            manual.push(Note {
                line,
                text: format!("no system recipe for {text}. Review the guest packages"),
            });
        }
    }
    for script in contents.scripts {
        manual.push(Note {
            line: script.line,
            text: format!("review script {} before adding guest checks", script.name),
        });
    }
    manual.sort_by_key(|note| note.line);
    manual.dedup();
    Ok(Converted {
        packages,
        manual,
        tasks: Vec::new(),
    })
}

fn convert(contents: Contents, recipes: Option<&Path>) -> Converted {
    let mut manual = contents.manual;
    let mut packages: Vec<String> = Vec::new();
    for Note { line, text } in contents.packages {
        if let Some(name) = recipe(&text, recipes) {
            if !packages.iter().any(|known| known == name) {
                packages.push(name.into());
                if LIBRARIES.contains(&name) {
                    let text = format!(
                        "{name} is a library. lithra dev adds its programs to PATH but does not set compiler paths"
                    );
                    manual.push(Note { line, text });
                }
            }
        } else {
            let text = format!("no recipe for {text}. Install it separately or package it");
            manual.push(Note { line, text });
        }
    }
    let mut tasks = Vec::new();
    let mut names = BTreeSet::new();
    for script in contents.scripts {
        if valid_name(&script.name) && names.insert(script.name.clone()) {
            tasks.push((script.name, script.body));
        } else {
            let text = format!("script {:?} has an invalid or repeated name", script.name);
            manual.push(Note {
                line: script.line,
                text,
            });
        }
    }
    manual.sort_by_key(|note| note.line);
    manual.dedup();
    Converted {
        packages,
        tasks,
        manual,
    }
}

/// Comments must stay on one line, whatever the Nix source contained.
fn comment(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

impl Converted {
    fn render(&self, source: &str, guest: bool) -> String {
        let mut out = format!("// Converted from {}.\n", comment(source));
        for note in &self.manual {
            let _ = writeln!(out, "// TODO line {}: {}", note.line, comment(&note.text));
        }
        let packages: Vec<_> = self.packages.iter().map(|name| quote(name)).collect();
        if guest {
            let _ = writeln!(
                out,
                "import lithra\n\npub pure fn system() -> lithra.System {{\n    lithra.System(hostname: \"workbench\", packages: [{}])\n}}",
                packages.join(", ")
            );
            return out;
        }
        let _ = write!(
            out,
            "import lithra\n\npub pure fn dev() -> lithra.Dev {{\n    lithra.Dev(\n        packages: [{}],\n",
            packages.join(", ")
        );
        if !self.tasks.is_empty() {
            out.push_str("        tasks: [\n");
            for (name, body) in &self.tasks {
                // The extra name becomes $0, so appended arguments start at $1.
                let _ = writeln!(
                    out,
                    "            lithra.Task(name: {name}, command: [\"bash\", \"-c\", {}, {name}]),",
                    quote(body),
                    name = quote(name)
                );
            }
            out.push_str("        ],\n");
        }
        out.push_str("    )\n}\n");
        out
    }
}

fn check(text: &str, recipes: Option<&Path>, guest: bool) -> Result<String, String> {
    if !guest {
        return Ok(Dev::parse(text.to_owned())?.plan(recipes)?.tree());
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let file = dir.path().join("system.mr");
    fs::write(&file, text).map_err(|e| e.to_string())?;
    lithra::os::System::read_known(&file).map_err(|e| e.to_string())?;
    Ok("Validated system packages. No guest has been built.".into())
}

fn platform(system: Option<String>, guest: bool) -> Result<String, String> {
    if !guest {
        return Ok(system.unwrap_or_else(host_system));
    }
    if system.as_deref().is_some_and(|s| s != "x86_64-linux") {
        return Err("guest migration requires --system x86_64-linux".into());
    }
    Ok("x86_64-linux".into())
}

pub fn run(args: Migrate) -> Result<(), String> {
    let Migrate {
        file,
        output,
        shell,
        system,
        recipes,
        dry_run,
        guest,
        strict,
    } = args;
    let show = file.display();
    if !dry_run && output.symlink_metadata().is_ok() {
        return Err(format!(
            "{} already exists. Choose another path with --output",
            output.display()
        ));
    }
    let source = fs::read_to_string(&file).map_err(|e| format!("{show}: {e}"))?;
    if source.len() > MAX_SOURCE {
        return Err(format!("{show}: expected at most 256 KiB"));
    }
    let chars: Vec<char> = source.chars().collect();
    let tree = nix::parse(&chars).map_err(|e| format!("{show}: {e}"))?;
    let system = platform(system, guest)?;
    let reader = Reader::new(&chars, &system);
    let shells = reader.shells(&tree);
    reader.complete().map_err(|e| format!("{show}: {e}"))?;
    if shells.is_empty() {
        let files = reader.files.borrow().join(", ");
        let hint = if files.is_empty() {
            "Shells built by devenv, numtide/devshell or a custom function need manual conversion"
                .into()
        } else {
            format!("Its shells refer to {files}. Try converting that file")
        };
        return Err(format!(
            "{show}: no nixpkgs mkShell found under devShells. {hint}"
        ));
    }
    let shell = select(&shells, shell.as_deref(), &system).map_err(|e| format!("{show}: {e}"))?;
    let contents = reader.contents(shell);
    reader.complete().map_err(|e| format!("{show}: {e}"))?;
    let converted = if guest {
        guest_shell(contents)?
    } else {
        convert(contents, recipes.as_deref())
    };

    for note in &converted.manual {
        eprintln!("  manual  {show}:{}: {}", note.line, comment(&note.text));
    }
    if converted.packages.is_empty() {
        return Err(format!(
            "{show}: no tool in shell {:?} has a Lithra recipe, so nothing was written",
            shell.name
        ));
    }
    let name = file
        .file_name()
        .map_or_else(|| show.to_string(), |name| name.to_string_lossy().into());
    let text = converted.render(&format!("{name}, shell {}", shell.name), guest);
    let preview = check(&text, recipes.as_deref(), guest)?;
    if strict && !converted.manual.is_empty() {
        return Err(format!(
            "manual items: {}. Nothing was written",
            converted.manual.len()
        ));
    }
    if dry_run {
        print!("{text}");
        return Ok(());
    }
    create(&output, &text)?;
    println!("{preview}");
    for (name, _) in &converted.tasks {
        println!("  task  {name}");
    }
    println!(
        "Created {}. Packages: {}. Tasks: {}. Manual items: {}.",
        output.display(),
        converted.packages.len(),
        converted.tasks.len(),
        converted.manual.len()
    );
    println!("Versions come from Lithra recipes and can differ from flake.lock.");
    if guest {
        println!(
            "Review the recipe with lithra preview {} --dry-run. Select gcc explicitly if needed.",
            output.display()
        );
    } else {
        println!(
            "Programs that mkShell adds itself, such as a C compiler, must come from the host."
        );
    }
    Ok(())
}
