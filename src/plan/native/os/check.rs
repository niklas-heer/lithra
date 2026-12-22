//! Explain recipe problems before a lock, download or build starts.
use super::{BTreeSet, Error, Path, Pin, SCHEMA, System, io, packages, valid_name};
use crate::plan::system::validate_hostname;
use morrow::{Diagnostic, RenderOptions, SourceId, SourceSet, Span, render_diagnostic};
use std::ops::Range;

/// Requestable names with a description and other names people try first.
/// A test keeps this list aligned with the resolver.
const PACKAGES: &[(&str, &str, &[&str])] = &[
    ("bash", "Bourne Again shell", &[]),
    ("bat", "Print files with syntax highlighting", &["batcat"]),
    ("busybox", "Compact versions of common Unix tools", &[]),
    (
        "curl",
        "Transfer data over HTTP and HTTPS",
        &["libcurl", "wget"],
    ),
    ("fd", "Find files by name", &["fdfind", "fd-find"]),
    ("fzf", "Interactive fuzzy finder", &[]),
    (
        "gcc",
        "GNU C compiler, linker and musl headers",
        &["cc", "build-essential"],
    ),
    ("git", "Version control with HTTPS support", &["git-core"]),
    (
        "jq",
        "Query and edit JSON on the command line",
        &["json", "gojq"],
    ),
    (
        "libvncserver",
        "Graphical terminal served over VNC, for desktop systems",
        &["vnc", "desktop", "terminal"],
    ),
    (
        "make",
        "Run build rules from a Makefile",
        &["gmake", "gnumake"],
    ),
    (
        "musl",
        "Small C standard library",
        &["libc", "libc6-dev", "musl-dev"],
    ),
    ("patch", "Apply diff files", &["gnupatch"]),
    (
        "python3",
        "Python with its standard library and SQLite",
        &["python", "python3-minimal"],
    ),
    (
        "ripgrep",
        "Search file contents with regular expressions",
        &["rg"],
    ),
    ("rsync", "Copy and synchronize directory trees", &[]),
    (
        "sqlite3",
        "SQL database engine and shell",
        &["sqlite", "libsqlite3-dev"],
    ),
    ("tinycc", "Small, fast C compiler", &["tcc"]),
    ("unzip", "Extract ZIP archives", &[]),
    ("zip", "Create ZIP archives", &[]),
    ("zstd", "Compress and extract Zstandard files", &[]),
];

/// A package recipes can request, as shown by search and the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Available {
    pub name: &'static str,
    pub version: String,
    pub summary: &'static str,
    pub aliases: &'static [&'static str],
    pub dependencies: Vec<String>,
}

fn catalog() -> io::Result<Vec<Pin>> {
    Ok(serde_json::from_slice(include_bytes!("catalog.json"))?)
}

/// List every requestable package from the embedded catalog.
///
/// # Errors
/// Reports a malformed embedded catalog.
pub fn available() -> io::Result<Vec<Available>> {
    let pins = catalog()?;
    PACKAGES
        .iter()
        .map(|&(name, summary, aliases)| {
            let pin = pins
                .iter()
                .find(|pin| pin.name == name)
                .ok_or_else(|| Error::other(format!("source catalog has no {name}")))?;
            Ok(Available {
                name,
                version: pin.version.clone(),
                summary,
                aliases,
                dependencies: pin.dependencies.clone(),
            })
        })
        .collect()
}

/// Search names, descriptions and common alternatives without opening a store.
///
/// # Errors
/// Reports a malformed embedded catalog.
pub fn search(term: &str) -> io::Result<Vec<Available>> {
    let term = term.to_lowercase();
    let mut found = available()?;
    found.retain(|pkg| {
        pkg.name.contains(&term)
            || pkg.summary.to_lowercase().contains(&term)
            || pkg.aliases.iter().any(|alias| alias.contains(&term))
    });
    Ok(found)
}

fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut diagonal = i;
        let mut left = i.saturating_add(1);
        if let Some(first) = row.first_mut() {
            *first = left;
        }
        for (cell, y) in row.iter_mut().skip(1).zip(b.bytes()) {
            let above = *cell;
            left = diagonal
                .saturating_add(usize::from(x != y))
                .min(above.saturating_add(1))
                .min(left.saturating_add(1));
            *cell = left;
            diagonal = above;
        }
    }
    row.last().copied().unwrap_or_default()
}

/// The closest requestable package for a misspelled or alternative name.
#[must_use]
pub fn suggest(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    if name.is_empty() {
        return None;
    }
    if let Some((known, ..)) = PACKAGES
        .iter()
        .find(|(known, _, aliases)| *known == name || aliases.contains(&name.as_str()))
    {
        return Some(known);
    }
    let limit = if name.len() < 4 { 1 } else { 2 };
    PACKAGES
        .iter()
        .map(|(known, ..)| (distance(&name, known), *known))
        .filter(|(gap, known)| *gap <= limit && *gap < known.len().min(name.len()))
        .min()
        .map(|(_, known)| known)
}

/// The source location that best explains a rejected value.
enum Near {
    Setting(&'static str),
    Text(String),
    Package(String),
}

struct Fault {
    code: &'static str,
    message: String,
    help: Option<String>,
    near: Near,
    replacement: Option<&'static str>,
}

impl Fault {
    const fn new(message: String, near: Near) -> Self {
        Self {
            code: "L0002",
            message,
            help: None,
            near,
            replacement: None,
        }
    }

    fn help(mut self, text: impl Into<String>) -> Self {
        self.help = Some(text.into());
        self
    }

    fn plain(&self) -> String {
        self.help.as_ref().map_or_else(
            || self.message.clone(),
            |help| format!("{}. {help}", self.message),
        )
    }
}

/// One rejected setting. Offsets are bytes in the checked source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub message: String,
    pub help: Option<String>,
    pub span: Option<Range<usize>>,
    /// A package that can replace the quoted name at `span`.
    pub replacement: Option<&'static str>,
}

fn unknown(name: &str) -> Option<Fault> {
    if PACKAGES.iter().any(|(known, ..)| *known == name) {
        return None;
    }
    let mut fault = Fault::new(
        format!("unknown source package {name:?}"),
        Near::Package(name.into()),
    );
    fault.code = "L0001";
    fault.replacement = suggest(name);
    let help = match fault.replacement {
        Some(known) => format!("Did you mean {known:?}?"),
        None if catalog().is_ok_and(|pins| pins.iter().any(|pin| pin.name == name)) => {
            format!("Lithra adds {name} to a lock when another package needs it")
        }
        None => "Run lithra os search to list the available packages".into(),
    };
    Some(fault.help(help))
}

fn names<'a>(items: impl Iterator<Item = &'a str>, kind: &str) -> Vec<Fault> {
    let mut seen = BTreeSet::new();
    items
        .filter_map(|name| {
            let message = if !valid_name(name) || name.len() > 63 {
                format!("invalid {kind} {name:?}")
            } else if seen.insert(name) {
                return None;
            } else {
                format!("duplicate {kind} {name:?}")
            };
            Some(Fault::new(message, Near::Text(name.into())))
        })
        .collect()
}

impl System {
    fn faults(&self) -> Vec<Fault> {
        let mut found = Vec::new();
        if let Err(message) = validate_hostname(&self.hostname) {
            found.push(Fault::new(message, Near::Text(self.hostname.clone())));
        }
        if !(128..=65536).contains(&self.memory) {
            found.push(Fault::new(
                format!("expected memory in 128..65536 MiB, got {}", self.memory),
                Near::Setting("memory"),
            ));
        }
        if !(1..=64).contains(&self.cpus) {
            found.push(Fault::new(
                format!("expected cpus in 1..64, got {}", self.cpus),
                Near::Setting("cpus"),
            ));
        }
        found.extend(names(self.users.iter().map(String::as_str), "user"));
        for user in &self.users {
            if user == "root"
                || user.len() > 32
                || !user.starts_with(|c: char| c.is_ascii_lowercase())
            {
                found.push(Fault::new(
                    format!(
                        "expected a non-root user starting with a lowercase letter, got {user:?}"
                    ),
                    Near::Text(user.clone()),
                ));
            }
        }
        found.extend(names(
            self.services.iter().map(|s| s.name.as_str()),
            "service",
        ));
        for svc in &self.services {
            let near = || Near::Text(svc.name.clone());
            if svc.retries > 10 {
                found.push(Fault::new(
                    format!(
                        "expected retries in 0..10 for service {}, got {}",
                        svc.name, svc.retries
                    ),
                    near(),
                ));
            }
            if svc.run.trim().is_empty() {
                found.push(
                    Fault::new(format!("service {} needs a command", svc.name), near())
                        .help("Set run to a command that stays in the foreground"),
                );
            }
            if svc.user != "root" && !self.users.contains(&svc.user) {
                found.push(
                    Fault::new(
                        format!(
                            "service {} runs as undeclared user {:?}",
                            svc.name, svc.user
                        ),
                        Near::Text(svc.user.clone()),
                    )
                    .help(format!("Add {:?} to users", svc.user)),
                );
            }
        }
        if self.packages.is_empty() {
            found.push(Fault::new(
                "expected at least one package".into(),
                Near::Setting("packages"),
            ));
        }
        let mut seen = BTreeSet::new();
        for name in &self.packages {
            let message = if !packages::safe(name) {
                format!("invalid package name {name:?}")
            } else if seen.insert(name) {
                continue;
            } else {
                format!("duplicate package {name:?}")
            };
            found.push(Fault::new(message, Near::Package(name.clone())));
        }
        found
    }

    fn unknown(&self) -> Vec<Fault> {
        self.packages
            .iter()
            .filter(|name| packages::safe(name))
            .filter_map(|name| unknown(name))
            .collect()
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        self.faults()
            .first()
            .map_or(Ok(()), |fault| Err(Error::other(fault.plain())))
    }

    /// Check package names against the embedded catalog.
    ///
    /// # Errors
    /// Names every unavailable package and suggests close matches.
    pub fn require_known_packages(&self) -> io::Result<()> {
        let found = self.unknown();
        if found.is_empty() {
            return Ok(());
        }
        let lines: Vec<_> = found.iter().map(Fault::plain).collect();
        Err(Error::other(lines.join("\n")))
    }

    /// Evaluate a recipe and require packages from this release's catalog.
    /// Saved systems can outlive the catalog, so [`System::read`] accepts any name.
    ///
    /// # Errors
    /// As for [`System::read`], plus a source excerpt for each unknown package.
    pub fn read_known(path: &Path) -> io::Result<Self> {
        let text = super::source(path)?;
        let system = super::evaluate(path, text.clone())?;
        report(path, &text, system.faults())?;
        report(path, &text, system.unknown())?;
        Ok(system)
    }

    pub(super) fn read_valid(path: &Path) -> io::Result<Self> {
        let text = super::source(path)?;
        let system = super::evaluate(path, text.clone())?;
        report(path, &text, system.faults())?;
        Ok(system)
    }
}

fn literal_faults(text: &str) -> Vec<Fault> {
    let mut seen = BTreeSet::new();
    scan(text)
        .strings
        .iter()
        .filter(|s| s.package && s.closed && packages::safe(&s.value))
        .filter(|s| seen.insert(s.value.as_str()))
        .filter_map(|s| unknown(&s.value))
        .collect()
}

/// Check unsaved source as an editor would. Incomplete code still reports unknown packages.
#[must_use]
pub fn problems(path: &Path, text: &str) -> Vec<Problem> {
    let faults = super::evaluate(path, text.to_owned()).map_or_else(
        |_| literal_faults(text),
        |system| {
            let mut faults = system.faults();
            faults.extend(system.unknown());
            faults
        },
    );
    faults
        .into_iter()
        .map(|fault| locate(text, fault))
        .collect()
}

fn locate(text: &str, fault: Fault) -> Problem {
    let source = scan(text);
    let literal = |value: &str, package: bool| {
        source
            .strings
            .iter()
            .rfind(|s| s.value == value && (s.package || !package))
            .map(|s| s.span.clone())
    };
    let span = match &fault.near {
        Near::Setting(name) => source.system().and_then(|call| {
            call.fields
                .iter()
                .find(|(field, _)| field == name)
                .map(|(_, span)| span.clone())
        }),
        Near::Text(value) => literal(value, false),
        Near::Package(name) => literal(name, true).or_else(|| literal(name, false)),
    };
    // A computed name has no literal to replace.
    let replacement = fault.replacement.filter(|_| span.is_some());
    Problem {
        code: fault.code,
        message: fault.message,
        help: fault.help,
        span: span.or_else(|| source.system().map(|call| call.name_span.clone())),
        replacement,
    }
}

fn report(path: &Path, text: &str, faults: Vec<Fault>) -> io::Result<()> {
    if faults.is_empty() {
        return Ok(());
    }
    let mut sources = SourceSet::new();
    let id = sources
        .add(path.display().to_string(), text)
        .map_err(|e| Error::other(e.to_string()))?;
    let lines: Vec<_> = faults
        .into_iter()
        .map(|fault| render(&sources, id, locate(text, fault)))
        .collect();
    Err(Error::other(lines.join("\n")))
}

fn render(sources: &SourceSet, id: SourceId, problem: Problem) -> String {
    let span = problem.span.unwrap_or_default();
    let offset = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let mut diagnostic = Diagnostic::error(
        problem.code,
        Span::new(id, offset(span.start), offset(span.end)),
        problem.message,
    );
    diagnostic.hint = problem.help;
    render_diagnostic(&diagnostic, Some(sources), RenderOptions::plain())
}

/// A quoted value in a recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Literal {
    pub value: String,
    /// The literal including its quotes.
    pub span: Range<usize>,
    pub closed: bool,
    /// Whether it is an item in the packages setting of a `System` call.
    pub package: bool,
}

struct Call {
    name: String,
    name_span: Range<usize>,
    fields: Vec<(String, Range<usize>)>,
}

struct Frame {
    open: char,
    call: Option<usize>,
    field: String,
}

#[derive(Default)]
struct Scan {
    strings: Vec<Literal>,
    calls: Vec<Call>,
    /// Brackets still open at the end of the scanned text.
    stack: Vec<Frame>,
    /// The next token starts a call argument.
    argument: bool,
}

impl Scan {
    fn system(&self) -> Option<&Call> {
        self.calls.iter().find(|call| call.name == "System")
    }

    fn in_packages(&self) -> bool {
        self.stack.last().is_some_and(|top| top.open == '[')
            && self
                .stack
                .iter()
                .rev()
                .take_while(|frame| frame.open != '{')
                .any(|frame| {
                    frame.field == "packages"
                        && frame
                            .call
                            .and_then(|i| self.calls.get(i))
                            .is_some_and(|call| call.name == "System")
                })
    }

    fn string(&mut self, text: &str, at: usize) -> usize {
        let start = at.saturating_add(1);
        let mut escaped = false;
        let mut end = text.len();
        let mut closed = false;
        for (i, c) in text.get(start..).unwrap_or_default().char_indices() {
            let here = start.saturating_add(i);
            if c == '\n' || (c == '"' && !escaped) {
                end = here;
                closed = c == '"';
                break;
            }
            escaped = c == '\\' && !escaped;
        }
        let next = end.saturating_add(usize::from(closed));
        let package = self.in_packages();
        self.strings.push(Literal {
            value: text.get(start..end).unwrap_or_default().into(),
            span: at..next,
            closed,
            package,
        });
        next
    }

    fn bracket(&mut self, open: char, word: Option<&Range<usize>>, text: &str) {
        let name = word.and_then(|span| Some((text.get(span.clone())?, span)));
        let call = name.filter(|_| open == '(').map(|(name, span)| {
            self.calls.push(Call {
                name: name.into(),
                name_span: span.clone(),
                fields: Vec::new(),
            });
            self.calls.len().saturating_sub(1)
        });
        self.stack.push(Frame {
            open,
            call,
            field: String::new(),
        });
        self.argument = call.is_some();
    }

    fn label(&mut self, span: Range<usize>, text: &str) {
        let Some(frame) = self.stack.last_mut() else {
            return;
        };
        if let Some(call) = frame.call.and_then(|i| self.calls.get_mut(i))
            && let Some(name) = text.get(span.clone())
        {
            name.clone_into(&mut frame.field);
            call.fields.push((name.into(), span));
        }
    }
}

/// Find literals and named arguments without requiring complete syntax.
fn scan(text: &str) -> Scan {
    let mut out = Scan::default();
    let mut word: Option<Range<usize>> = None;
    let mut at = 0usize;
    while let Some(rest) = text.get(at..)
        && let Some(c) = rest.chars().next()
    {
        let mut next = at.saturating_add(c.len_utf8());
        if c.is_whitespace() {
            at = next;
            continue;
        }
        if rest.starts_with("//") {
            at = at.saturating_add(rest.find('\n').unwrap_or(rest.len()));
            continue;
        }
        let previous = word.take();
        let argument = std::mem::take(&mut out.argument);
        if c.is_ascii_alphabetic() || c == '_' {
            let len = rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            next = at.saturating_add(len);
            let tail = rest.get(len..).unwrap_or_default();
            let skipped = match rest.get(..len) {
                Some("f") if tail.starts_with('"') => quoted(tail, '"'),
                Some("b") if tail.starts_with('\'') => quoted(tail, '\''),
                Some("r") => raw(tail),
                _ => 0,
            };
            if skipped == 0 {
                word = Some(at..next);
                // A partial name at the end can still become an argument label.
                out.argument = argument && tail.is_empty();
            }
            at = next.saturating_add(skipped);
            continue;
        }
        match c {
            '"' => next = out.string(text, at),
            '(' | '[' | '{' => out.bracket(c, previous.as_ref(), text),
            ')' | ']' | '}' => {
                out.stack.pop();
            }
            ':' => {
                if let Some(span) = previous {
                    out.label(span, text);
                }
            }
            ',' => {
                if let Some(frame) = out.stack.last_mut() {
                    frame.field.clear();
                    out.argument = frame.call.is_some();
                }
            }
            _ => {}
        }
        at = next;
    }
    out
}

fn quoted(text: &str, quote: char) -> usize {
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        if c == '\n' || (c == quote && !escaped) {
            return i.saturating_add(1);
        }
        escaped = c == '\\' && !escaped;
    }
    text.len()
}

fn raw(text: &str) -> usize {
    let hashes = text.bytes().take_while(|b| *b == b'#').count();
    if text.as_bytes().get(hashes) != Some(&b'"') {
        return 0;
    }
    let start = hashes.saturating_add(1);
    let close = format!("\"{}", "#".repeat(hashes));
    text.get(start..)
        .and_then(|body| body.find(&close))
        .map_or(text.len(), |end| {
            start.saturating_add(end).saturating_add(close.len())
        })
}

/// The package literal at a byte offset, including one that is still being typed.
#[must_use]
pub fn package_at(text: &str, offset: usize) -> Option<Literal> {
    scan(text).strings.into_iter().find(|s| {
        let end = s.span.end.saturating_sub(usize::from(s.closed));
        s.package && s.span.start < offset && offset <= end
    })
}

/// All literal package names in a recipe, in source order.
#[must_use]
pub fn listed_packages(text: &str) -> Vec<String> {
    scan(text)
        .strings
        .into_iter()
        .filter(|s| s.package && s.closed)
        .map(|s| s.value)
        .collect()
}

/// A documented setting from the schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub name: &'static str,
    /// Its type, followed by the default for optional settings.
    pub kind: &'static str,
    pub help: String,
}

/// Read setting documentation from the schema shared with the evaluator.
#[must_use]
pub fn settings(record: &str) -> Vec<Setting> {
    let header = format!("pub record {record} {{");
    let mut found = Vec::new();
    let mut help = Vec::new();
    for line in SCHEMA
        .lines()
        .skip_while(|line| *line != header)
        .skip(1)
        .take_while(|line| *line != "}")
    {
        let line = line.trim();
        if let Some(text) = line.strip_prefix("///") {
            help.push(text.trim());
        } else if let Some((name, kind)) = line.split_once(':') {
            found.push(Setting {
                name,
                kind: kind.trim().trim_end_matches(','),
                help: help.join(" "),
            });
            help.clear();
        }
    }
    found
}

/// Settings that can start at this offset, omitting ones already present in the call.
#[must_use]
pub fn settings_at(text: &str, offset: usize) -> Vec<Setting> {
    let before = scan(text.get(..offset).unwrap_or_default());
    if !before.argument || before.strings.last().is_some_and(|s| !s.closed) {
        return Vec::new();
    }
    let Some(index) = before.stack.last().and_then(|frame| frame.call) else {
        return Vec::new();
    };
    // Calls are numbered in source order, so the full scan gives this one the same index.
    let full = scan(text);
    let Some(call) = full.calls.get(index) else {
        return Vec::new();
    };
    if !matches!(call.name.as_str(), "System" | "Service") {
        return Vec::new();
    }
    let mut found = settings(&call.name);
    found.retain(|setting| !call.fields.iter().any(|(name, _)| name == setting.name));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_cover_exactly_the_resolvable_packages() {
        for pin in catalog().unwrap() {
            let described = PACKAGES.iter().any(|(name, ..)| *name == pin.name);
            let resolves = packages::resolve(std::slice::from_ref(&pin.name)).is_ok();
            assert_eq!(described, resolves, "{}", pin.name);
        }
        assert_eq!(available().unwrap().len(), PACKAGES.len());
        assert!(PACKAGES.is_sorted_by_key(|(name, ..)| name));
    }

    #[test]
    fn suggest_common_names_and_typos_without_guessing() {
        for (name, expected) in [
            ("rg", Some("ripgrep")),
            ("ripgerp", Some("ripgrep")),
            ("python", Some("python3")),
            ("Git", Some("git")),
            ("gti", None),
            ("firefox", None),
            ("", None),
        ] {
            assert_eq!(suggest(name), expected, "{name}");
        }
    }

    #[test]
    fn scan_ignores_comments_other_records_and_special_strings() {
        let text = r##"// System(packages: ["comment"])
let raw = r#"System(packages: ["raw"])"#
lithra.Dev(packages: ["native"])
lithra.System(checks: ["check"], packages: base.concat(["jq", f"{x}", "é"]), users: ["dev"])"##;
        assert_eq!(listed_packages(text), ["jq", "é"]);
        let start = text.find("\"jq").unwrap();
        assert_eq!(package_at(text, start), None);
        assert_eq!(package_at(text, start + 2).unwrap().value, "jq");
        assert_eq!(package_at(text, start + 4), None);
        // Incomplete source must finish and keep the item under the cursor.
        let partial = "System(packages: [\"ri\n";
        let item = package_at(partial, 21).unwrap();
        assert!(!item.closed && item.value == "ri");
        for end in 0..=text.len() {
            if let Some(prefix) = text.get(..end) {
                scan(prefix);
            }
        }
    }

    #[test]
    fn offer_missing_settings_only_at_argument_starts() {
        let text = "lithra.System(hostname: \"a\", me, cpus: 2, services: [lithra.Service()])";
        let names =
            |offset| -> Vec<_> { settings_at(text, offset).iter().map(|s| s.name).collect() };
        let partial = names(text.find("me,").unwrap() + 2);
        assert!(partial.contains(&"memory") && partial.contains(&"packages"));
        assert!(!partial.contains(&"hostname") && !partial.contains(&"cpus"));
        assert!(names(text.find("\"a").unwrap() + 1).is_empty());
        assert!(names(text.find("2,").unwrap() + 1).is_empty());
        assert_eq!(names(text.find("()").unwrap() + 1).first(), Some(&"name"));
        for record in ["System", "Service"] {
            for setting in settings(record) {
                assert!(!setting.help.is_empty(), "{record}.{}", setting.name);
            }
        }
    }
}
