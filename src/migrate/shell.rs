//! Find `mkShell` calls and resolve their package lists by name, without evaluating Nix.
use super::nix::{Attr, Binding, Expr, Kind, line};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Bounds name lookups, so recursive definitions always terminate.
const MAX_DEPTH: usize = 64;
/// Bounds the whole search. Real project files need a few thousand steps.
const MAX_STEPS: usize = 200_000;

const BUILTINS: &[&str] = &[
    "abort",
    "builtins",
    "derivation",
    "false",
    "import",
    "map",
    "null",
    "throw",
    "toString",
    "true",
];
const LIST_KEYS: &[&str] = &[
    "packages",
    "buildInputs",
    "nativeBuildInputs",
    "propagatedBuildInputs",
    "propagatedNativeBuildInputs",
];
/// Derivation settings that only matter when Nix builds a package.
const BUILD_KEYS: &[&str] = &[
    "name",
    "pname",
    "version",
    "meta",
    "src",
    "phases",
    "dontUnpack",
    "strictDeps",
    "preferLocalBuild",
    "allowSubstitutes",
];
const STRICT_BASH: &str = "set -o errexit\nset -o nounset\nset -o pipefail\n";

struct Scope<'a> {
    frame: Frame<'a>,
    parent: Env<'a>,
}

enum Frame<'a> {
    Let(&'a [Binding]),
    Params(&'a [String]),
    With(&'a Expr),
}

type Env<'a> = Option<Rc<Scope<'a>>>;

#[expect(
    clippy::unnecessary_wraps,
    reason = "Every caller needs an Env, which is optional at the top level"
)]
fn push<'a>(parent: &Env<'a>, frame: Frame<'a>) -> Env<'a> {
    Some(Rc::new(Scope {
        frame,
        parent: parent.clone(),
    }))
}

enum Found<'a> {
    Value(&'a Expr, Env<'a>),
    Param,
    Missing,
}

/// One development shell in the file.
pub struct Shell<'a> {
    pub name: String,
    pub system: Option<String>,
    argument: &'a Expr,
    env: Env<'a>,
}

/// A message tied to a source line.
#[derive(PartialEq, Eq)]
pub struct Note {
    pub line: usize,
    pub text: String,
}

/// A shell script that `mkShell` would have put on PATH.
pub struct Script {
    pub line: usize,
    pub name: String,
    pub body: String,
}

/// Everything found in one shell, in source order.
#[derive(Default)]
pub struct Contents {
    pub packages: Vec<Note>,
    pub scripts: Vec<Script>,
    pub manual: Vec<Note>,
}

pub struct Reader<'a> {
    text: &'a [char],
    system: &'a str,
    steps: Cell<usize>,
    /// Files that define development shells outside this one.
    pub files: RefCell<Vec<String>>,
}

fn named(path: &[Attr]) -> Option<Vec<String>> {
    path.iter().cloned().collect()
}

fn single(path: &[Attr]) -> Option<&str> {
    match path {
        [Some(name)] => Some(name),
        _ => None,
    }
}

fn is_system(name: &str) -> bool {
    name.split_once('-').is_some_and(|(arch, os)| {
        matches!(os, "linux" | "darwin")
            && matches!(
                arch,
                "x86_64" | "aarch64" | "i686" | "armv6l" | "armv7l" | "riscv64" | "powerpc64le"
            )
    })
}

fn strs(path: &[String]) -> Vec<&str> {
    path.iter().map(String::as_str).collect()
}

impl<'a> Reader<'a> {
    pub const fn new(text: &'a [char], system: &'a str) -> Self {
        Self {
            text,
            system,
            steps: Cell::new(0),
            files: RefCell::new(Vec::new()),
        }
    }

    fn spent(&self) -> bool {
        self.steps.set(self.steps.get().saturating_add(1));
        self.steps.get() > MAX_STEPS
    }

    /// # Errors
    /// Fails when the file repeats definitions so often that the search cannot finish.
    pub fn complete(&self) -> Result<(), String> {
        if self.steps.get() > MAX_STEPS {
            return Err("this file is too complex to convert".into());
        }
        Ok(())
    }

    fn note(&self, expr: &Expr, text: String) -> Note {
        Note {
            line: line(self.text, expr.start),
            text,
        }
    }

    /// A short, single-line excerpt for messages.
    fn excerpt(&self, expr: &Expr) -> String {
        let length = expr.end.saturating_sub(expr.start);
        let source: String = self.text.iter().skip(expr.start).take(length).collect();
        let source = source.split_whitespace().collect::<Vec<_>>().join(" ");
        if source.chars().count() <= 60 {
            return source;
        }
        let short: String = source.chars().take(57).collect();
        format!("{short}...")
    }

    fn lookup(name: &str, env: &Env<'a>) -> Found<'a> {
        let mut current = env;
        while let Some(scope) = current {
            match scope.frame {
                Frame::Let(bindings) => {
                    for binding in bindings {
                        if single(&binding.path) == Some(name) {
                            return Found::Value(&binding.value, current.clone());
                        }
                        if binding.path.first() == Some(&Some(name.to_owned())) {
                            return Found::Param;
                        }
                    }
                }
                Frame::Params(names) if names.iter().any(|param| param == name) => {
                    return Found::Param;
                }
                Frame::Params(_) | Frame::With(_) => {}
            }
            current = &scope.parent;
        }
        Found::Missing
    }

    /// The scope that `inherit` reads from inside a recursive set or let.
    fn outer(env: &Env<'a>) -> Env<'a> {
        env.as_ref().and_then(|scope| scope.parent.clone())
    }

    /// Follow names, scopes and selections until reaching a structural expression.
    fn force(&self, expr: &'a Expr, env: &Env<'a>, depth: usize) -> (&'a Expr, Env<'a>) {
        let (mut expr, mut env) = (expr, env.clone());
        for _ in depth..MAX_DEPTH {
            if self.spent() {
                break;
            }
            let next = match &expr.kind {
                Kind::Ident(name) => match Self::lookup(name, &env) {
                    Found::Value(value, scope) => (value, scope),
                    Found::Param | Found::Missing => break,
                },
                Kind::Outer(name) => match Self::lookup(name, &Self::outer(&env)) {
                    Found::Value(value, scope) => (value, scope),
                    Found::Param | Found::Missing => break,
                },
                Kind::Let(bindings, body) => (&**body, push(&env, Frame::Let(bindings))),
                Kind::With(scope, body) => (&**body, push(&env, Frame::With(scope))),
                Kind::If(condition, yes, no) => match self.condition(condition, &env, depth) {
                    Some(true) => (&**yes, env.clone()),
                    Some(false) => (&**no, env.clone()),
                    None => break,
                },
                Kind::Select(base, path) => {
                    let Some(name) = single(path) else { break };
                    let (base, scope) = self.force(base, &env, depth.saturating_add(1));
                    let Kind::Set(recursive, bindings) = &base.kind else {
                        break;
                    };
                    let Some(binding) = bindings.iter().find(|b| single(&b.path) == Some(name))
                    else {
                        break;
                    };
                    let scope = if *recursive {
                        push(&scope, Frame::Let(bindings))
                    } else {
                        scope
                    };
                    (&binding.value, scope)
                }
                _ => break,
            };
            (expr, env) = next;
        }
        (expr, env)
    }

    /// Whether an expression names a nixpkgs flake input or channel.
    fn is_nixpkgs(expr: &Expr) -> bool {
        match &expr.kind {
            Kind::Ident(name) | Kind::Outer(name) => name.starts_with("nixpkgs"),
            Kind::Select(_, path) => {
                matches!(path.last(), Some(Some(name)) if name.starts_with("nixpkgs"))
            }
            Kind::Path(name) => name.starts_with("<nixpkgs"),
            _ => false,
        }
    }

    /// The attribute path of an expression inside nixpkgs. Empty means nixpkgs itself.
    fn package(&self, expr: &'a Expr, env: &Env<'a>, depth: usize) -> Option<Vec<String>> {
        if depth >= MAX_DEPTH || self.spent() {
            return None;
        }
        let deeper = depth.saturating_add(1);
        match &expr.kind {
            Kind::Ident(name) => self.package_name(name, env, deeper),
            Kind::Outer(name) => self.package_name(name, &Self::outer(env), deeper),
            Kind::Select(base, path) => {
                let split = path
                    .iter()
                    .position(|name| matches!(name.as_deref(), Some("legacyPackages" | "lib")));
                if let Some(index) = split {
                    let input = index
                        .checked_sub(1)
                        .and_then(|last| path.get(last))
                        .map_or_else(
                            || Self::is_nixpkgs(base),
                            |name| name.as_ref().is_some_and(|n| n.starts_with("nixpkgs")),
                        );
                    if input {
                        let library = path.get(index) == Some(&Some("lib".into()));
                        let skip = if library {
                            index
                        } else {
                            index.saturating_add(2)
                        };
                        return named(path.get(skip..)?);
                    }
                }
                if let Some(mut found) = self.package(base, env, deeper) {
                    found.extend(named(path)?);
                    return Some(found);
                }
                let (value, scope) = self.force(expr, env, deeper);
                if !std::ptr::eq(value, expr) {
                    return self.package(value, &scope, deeper);
                }
                // A helper result such as env.pkgs follows the same naming convention.
                let index = path.iter().position(|n| n.as_deref() == Some("pkgs"))?;
                named(path.get(index.saturating_add(1)..)?)
            }
            Kind::Apply(function, _) => {
                let Kind::Apply(import, source) = &function.kind else {
                    return None;
                };
                let import = matches!(&import.kind, Kind::Ident(name) if name == "import");
                (import && Self::is_nixpkgs(source)).then(Vec::new)
            }
            Kind::Let(..) | Kind::With(..) | Kind::If(..) => {
                let (value, scope) = self.force(expr, env, deeper);
                if std::ptr::eq(value, expr) {
                    return None;
                }
                self.package(value, &scope, deeper)
            }
            _ => None,
        }
    }

    fn package_name(&self, name: &str, env: &Env<'a>, depth: usize) -> Option<Vec<String>> {
        // Function arguments called pkgs and lib are nixpkgs by convention.
        let convention = || match name {
            "pkgs" => Some(Vec::new()),
            "lib" => Some(vec!["lib".to_owned()]),
            _ => None,
        };
        match Self::lookup(name, env) {
            Found::Value(value, scope) => self.package(value, &scope, depth).or_else(convention),
            Found::Param => convention(),
            Found::Missing if BUILTINS.contains(&name) => None,
            Found::Missing => {
                let mut current = env;
                while let Some(scope) = current {
                    if let Frame::With(target) = scope.frame {
                        let mut path = self.package(target, &scope.parent, depth)?;
                        let library = path.first().is_some_and(|first| first == "lib");
                        if !library || matches!(name, "optional" | "optionals" | "attrValues") {
                            path.push(name.to_owned());
                            return Some(path);
                        }
                    }
                    current = &scope.parent;
                }
                convention()
            }
        }
    }

    /// Decide conditions that depend only on the selected platform.
    fn condition(&self, expr: &'a Expr, env: &Env<'a>, depth: usize) -> Option<bool> {
        if depth >= MAX_DEPTH {
            return None;
        }
        let deeper = depth.saturating_add(1);
        match &expr.kind {
            Kind::Not(value) => self.condition(value, env, deeper).map(|known| !known),
            Kind::Binary("&&", left, right) => {
                Some(self.condition(left, env, deeper)? && self.condition(right, env, deeper)?)
            }
            Kind::Binary("||", left, right) => {
                Some(self.condition(left, env, deeper)? || self.condition(right, env, deeper)?)
            }
            _ => {
                let path = self.package(expr, env, deeper)?;
                let (arch, os) = self.system.split_once('-')?;
                let known = match strs(&path).as_slice() {
                    ["stdenv" | "hostPlatform", name] | ["stdenv", "hostPlatform", name] => *name,
                    _ => return None,
                };
                match known {
                    "isLinux" => Some(os == "linux"),
                    "isDarwin" => Some(os == "darwin"),
                    "isx86_64" => Some(arch == "x86_64"),
                    "isAarch64" => Some(arch == "aarch64"),
                    _ => None,
                }
            }
        }
    }

    /// Find every development shell. A file without outputs is read as shell.nix.
    pub fn shells(&self, file: &'a Expr) -> Vec<Shell<'a>> {
        let (top, _) = self.force(file, &None, 0);
        let flake = matches!(&top.kind, Kind::Set(_, bindings)
            if bindings.iter().any(|b| b.path.first() == Some(&Some("outputs".into()))));
        let path = if flake {
            Vec::new()
        } else {
            vec![Some("devShell".into())]
        };
        let mut shells = Vec::new();
        self.walk(file, &None, &path, 0, &mut shells);
        shells
    }

    fn walk(
        &self,
        expr: &'a Expr,
        env: &Env<'a>,
        path: &[Attr],
        depth: usize,
        shells: &mut Vec<Shell<'a>>,
    ) {
        if depth >= MAX_DEPTH || self.spent() {
            return;
        }
        let deeper = depth.saturating_add(1);
        let place = path
            .iter()
            .position(|name| matches!(name.as_deref(), Some("devShells" | "devShell")));
        if let Some(place) = place
            && let Some(argument) = self.mk_shell(expr, env)
        {
            let rest = path.iter().skip(place.saturating_add(1)).flatten();
            let (systems, names): (Vec<_>, Vec<_>) = rest.cloned().partition(|n| is_system(n));
            let name = if names.is_empty() {
                "default".into()
            } else {
                names.join(".")
            };
            let system = systems.into_iter().next();
            let known = |shell: &Shell<'_>| {
                shell.name == name
                    && shell.system == system
                    && std::ptr::eq(shell.argument, argument)
            };
            if !shells.iter().any(known) {
                shells.push(Shell {
                    name,
                    system,
                    argument,
                    env: env.clone(),
                });
            }
            return;
        }
        match &expr.kind {
            Kind::Set(recursive, bindings) => {
                let scope = if *recursive {
                    push(env, Frame::Let(bindings))
                } else {
                    env.clone()
                };
                for binding in bindings {
                    let mut place = path.to_vec();
                    place.extend(binding.path.iter().cloned());
                    self.walk(&binding.value, &scope, &place, deeper, shells);
                }
            }
            Kind::Let(bindings, body) => {
                self.walk(body, &push(env, Frame::Let(bindings)), path, deeper, shells);
            }
            Kind::With(scope, body) => {
                self.walk(body, &push(env, Frame::With(scope)), path, deeper, shells);
            }
            Kind::Lambda(params, body) => {
                let scope = push(env, Frame::Params(params));
                self.walk(body, &scope, path, deeper, shells);
            }
            Kind::Apply(left, right) | Kind::Binary(_, left, right) => {
                self.walk(left, env, path, deeper, shells);
                self.walk(right, env, path, deeper, shells);
            }
            Kind::If(condition, yes, no) => {
                let known = self.condition(condition, env, deeper);
                if known != Some(false) {
                    self.walk(yes, env, path, deeper, shells);
                }
                if known != Some(true) {
                    self.walk(no, env, path, deeper, shells);
                }
            }
            Kind::List(items) => {
                for item in items {
                    self.walk(item, env, path, deeper, shells);
                }
            }
            Kind::Ident(_) | Kind::Outer(_) | Kind::Select(..) => {
                let (value, scope) = self.force(expr, env, deeper);
                if !std::ptr::eq(value, expr) {
                    self.walk(value, &scope, path, deeper, shells);
                }
            }
            Kind::Path(file) if place.is_some() && !self.files.borrow().contains(file) => {
                self.files.borrow_mut().push(file.clone());
            }
            _ => {}
        }
    }

    /// Return the attributes passed to a nixpkgs `mkShell` or a plain shell derivation.
    fn mk_shell(&self, expr: &'a Expr, env: &Env<'a>) -> Option<&'a Expr> {
        let Kind::Apply(function, argument) = &expr.kind else {
            return None;
        };
        let target = match &function.kind {
            Kind::Apply(inner, _) => inner,
            _ => function,
        };
        let path = self.package(target, env, 0)?;
        match strs(&path).as_slice() {
            ["mkShell" | "mkShellNoCC"] | ["stdenv" | "stdenvNoCC", "mkDerivation"]
                if std::ptr::eq(target, function) =>
            {
                Some(argument)
            }
            ["mkShell" | "mkShellNoCC", "override"] if !std::ptr::eq(target, function) => {
                Some(argument)
            }
            _ => None,
        }
    }

    /// Read a shell's attributes and resolve its package lists.
    pub fn contents(&self, shell: &Shell<'a>) -> Contents {
        let mut contents = Contents::default();
        let mut attributes = Vec::new();
        self.merge(
            shell.argument,
            &shell.env,
            0,
            &mut attributes,
            &mut contents,
        );
        for (key, value, env) in attributes {
            self.attribute(&key, value, &env, &mut contents);
        }
        contents
    }

    /// Flatten a set, applying `//` updates in order.
    fn merge(
        &self,
        expr: &'a Expr,
        env: &Env<'a>,
        depth: usize,
        attributes: &mut Vec<(String, &'a Expr, Env<'a>)>,
        contents: &mut Contents,
    ) {
        let deeper = depth.saturating_add(1);
        let (value, scope) = self.force(expr, env, deeper);
        match &value.kind {
            Kind::Binary("//", left, right) if depth < MAX_DEPTH => {
                self.merge(left, &scope, deeper, attributes, contents);
                self.merge(right, &scope, deeper, attributes, contents);
            }
            Kind::Set(recursive, bindings) => {
                let scope = if *recursive {
                    push(&scope, Frame::Let(bindings))
                } else {
                    scope
                };
                for binding in bindings {
                    let Some(path) = named(&binding.path) else {
                        let text = "computed attribute name".into();
                        contents.manual.push(self.note(&binding.value, text));
                        continue;
                    };
                    // An update replaces the whole attribute, including nested keys.
                    let key = path.join(".");
                    attributes.retain(|(old, ..)| *old != key);
                    attributes.push((key, &binding.value, scope.clone()));
                }
            }
            _ => {
                let text = format!("computed shell attributes `{}`", self.excerpt(expr));
                contents.manual.push(self.note(expr, text));
            }
        }
    }

    fn attribute(&self, key: &str, value: &'a Expr, env: &Env<'a>, contents: &mut Contents) {
        if LIST_KEYS.contains(&key) {
            self.list(value, env, 0, contents);
            return;
        }
        if BUILD_KEYS.contains(&key) {
            return;
        }
        let (known, _) = self.force(value, env, 0);
        let text = match key {
            "shellHook" => {
                if matches!(&known.kind, Kind::Str(Some(text)) if text.trim().is_empty()) {
                    return;
                }
                "shellHook does not run in Lithra. Put its commands in a task".into()
            }
            "inputsFrom" => {
                if matches!(&known.kind, Kind::List(items) if items.is_empty()) {
                    return;
                }
                "inputsFrom is not followed. Add the tools those packages need".into()
            }
            "env" => {
                if let Kind::Set(_, bindings) = &known.kind {
                    for binding in bindings {
                        let name =
                            named(&binding.path).map_or_else(|| "env".into(), |p| p.join("."));
                        contents.manual.push(self.variable(&name, &binding.value));
                    }
                    return;
                }
                format!("computed environment `{}`", self.excerpt(value))
            }
            _ => {
                let name = key.strip_prefix("env.").unwrap_or(key);
                contents.manual.push(self.variable(name, value));
                return;
            }
        };
        contents.manual.push(self.note(value, text));
    }

    /// Name a variable without repeating its value, which could be private.
    fn variable(&self, name: &str, value: &Expr) -> Note {
        let text =
            format!("attribute {name} sets an environment variable. Set it before lithra dev");
        self.note(value, text)
    }

    fn list(&self, expr: &'a Expr, env: &Env<'a>, depth: usize, contents: &mut Contents) {
        if depth >= MAX_DEPTH || self.spent() {
            contents
                .manual
                .push(self.note(expr, "recursive package list".into()));
            return;
        }
        let deeper = depth.saturating_add(1);
        let (value, scope) = self.force(expr, env, deeper);
        match &value.kind {
            Kind::List(items) => {
                for item in items {
                    self.item(item, &scope, deeper, contents);
                }
                return;
            }
            Kind::Binary("++", left, right) => {
                self.list(left, &scope, deeper, contents);
                self.list(right, &scope, deeper, contents);
                return;
            }
            Kind::Apply(function, last)
                if self.apply_list(function, last, &scope, deeper, contents) =>
            {
                return;
            }
            _ => {}
        }
        let text = format!("computed package list `{}`", self.excerpt(value));
        contents.manual.push(self.note(value, text));
    }

    /// Handle `lib.optionals`, `lib.optional` and `attrValues`. Return false for other calls.
    fn apply_list(
        &self,
        function: &'a Expr,
        last: &'a Expr,
        env: &Env<'a>,
        depth: usize,
        contents: &mut Contents,
    ) -> bool {
        if let Kind::Apply(callee, condition) = &function.kind {
            let path = self.package(callee, env, depth).unwrap_or_default();
            let many = match strs(&path).as_slice() {
                ["lib", "optionals"] => true,
                ["lib", "optional"] => false,
                _ => return false,
            };
            match self.condition(condition, env, depth) {
                Some(true) if many => self.list(last, env, depth, contents),
                Some(true) => self.item(last, env, depth, contents),
                Some(false) => {}
                None => return false,
            }
            return true;
        }
        let builtin = matches!(&function.kind, Kind::Select(base, path)
            if matches!(&base.kind, Kind::Ident(name) if name == "builtins")
                && single(path) == Some("attrValues"));
        let library = || {
            self.package(function, env, depth)
                .is_some_and(|path| path == ["lib", "attrValues"])
        };
        if !builtin && !library() {
            return false;
        }
        let (set, scope) = self.force(last, env, depth);
        let Kind::Set(false, bindings) = &set.kind else {
            return false;
        };
        for binding in bindings {
            self.item(&binding.value, &scope, depth, contents);
        }
        true
    }

    fn item(&self, expr: &'a Expr, env: &Env<'a>, depth: usize, contents: &mut Contents) {
        if let Some(path) = self.package(expr, env, depth) {
            contents.packages.push(self.note(expr, path.join(".")));
            return;
        }
        let (value, scope) = self.force(expr, env, depth);
        if let Kind::Apply(function, last) = &value.kind
            && self.script(function, last, &scope, depth, contents)
        {
            return;
        }
        let text = format!("computed package `{}`", self.excerpt(value));
        contents.manual.push(self.note(value, text));
    }

    fn literal(&self, expr: &'a Expr, env: &Env<'a>) -> Option<&'a str> {
        match &self.force(expr, env, 0).0.kind {
            Kind::Str(Some(text)) => Some(text),
            _ => None,
        }
    }

    /// Convert literal `writeShellScriptBin` and `writeShellApplication` calls.
    fn script(
        &self,
        function: &'a Expr,
        last: &'a Expr,
        env: &Env<'a>,
        depth: usize,
        contents: &mut Contents,
    ) -> bool {
        let line = line(self.text, function.start);
        if let Kind::Apply(callee, name) = &function.kind {
            let path = self.package(callee, env, depth);
            if path.is_none_or(|path| path != ["writeShellScriptBin"]) {
                return false;
            }
            let Some((name, body)) = self.literal(name, env).zip(self.literal(last, env)) else {
                return false;
            };
            contents.scripts.push(Script {
                line,
                name: name.into(),
                body: body.into(),
            });
            return true;
        }
        let path = self.package(function, env, depth);
        if path.is_none_or(|path| path != ["writeShellApplication"]) {
            return false;
        }
        let (set, scope) = self.force(last, env, depth);
        let Kind::Set(false, bindings) = &set.kind else {
            return false;
        };
        let find = |key: &str| bindings.iter().find(|b| single(&b.path) == Some(key));
        // Any setting that changes what the script does needs a person to look at it.
        let plain = bindings.iter().all(|b| {
            matches!(
                single(&b.path),
                Some("name" | "text" | "runtimeInputs" | "meta" | "excludeShellChecks")
            )
        });
        let text = |key| find(key).and_then(|b| self.literal(&b.value, &scope));
        let Some((name, body)) = text("name").zip(text("text")).filter(|_| plain) else {
            return false;
        };
        contents.scripts.push(Script {
            line,
            name: name.into(),
            body: format!("{STRICT_BASH}{body}"),
        });
        if let Some(inputs) = find("runtimeInputs") {
            self.list(&inputs.value, &scope, depth, contents);
        }
        true
    }
}
