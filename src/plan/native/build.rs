//! Native builders run trusted upstream code, with declared inputs first.
use super::{Build, Sdk, Store};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as ID;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{self, Error},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(super) fn download(url: &str, mut dest: &File) -> io::Result<()> {
    static CLIENT: std::sync::LazyLock<ureq::Agent> = std::sync::LazyLock::new(|| {
        #[expect(
            clippy::duration_suboptimal_units,
            reason = "The Rust 1.90 bootstrap compiler predates Duration::from_mins"
        )]
        const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_global(Some(TIMEOUT))
            .build();
        ureq::Agent::new_with_config(config)
    });
    let mut retries = [1, 2].into_iter();
    let mut response = loop {
        match CLIENT.get(url).call() {
            Ok(response) => break response,
            Err(error) => {
                if !matches!(error, ureq::Error::StatusCode(400..=499))
                    && let Some(delay) = retries.next()
                {
                    std::thread::sleep(std::time::Duration::from_secs(delay));
                    continue;
                }
                return Err(Error::other(format!("download {url}: {error}")));
            }
        }
    };
    io::copy(&mut response.body_mut().as_reader(), &mut dest)?;
    Ok(())
}

impl Store {
    pub(in crate::plan) fn fetch(&self, url: &str, hash: &str) -> io::Result<PathBuf> {
        let downloads = self.root.join("downloads");
        let archive = downloads.join(ID.encode(Sha256::digest(hash)));
        let verify = |file: &Path| -> io::Result<()> {
            let actual = super::archive_hash(file, hash)?;
            if actual != hash {
                return Err(Error::other(format!(
                    "{} mismatch for {url}: expected {hash}, got {actual} at {}",
                    if hash.starts_with("sha512-") {
                        "SHA-512"
                    } else {
                        "SHA-256"
                    },
                    file.display()
                )));
            }
            Ok(())
        };
        if archive.try_exists()? {
            verify(&archive)?;
            return Ok(archive);
        }
        if self.offline {
            return Err(Error::other(format!("offline: missing source {url}")));
        }
        let tmp = tempfile::NamedTempFile::new_in(downloads)?;
        // Keep the upstream URL in saved plans. Try the GNU mirror used for
        // GCC first, and check either response against the same source hash.
        if let Some(path) = url.strip_prefix("https://ftp.gnu.org/gnu/") {
            let mirror = format!("https://ftp.fau.de/gnu/{path}");
            if download(&mirror, tmp.as_file()).is_err() {
                download(url, &File::create(tmp.path())?)?;
            }
        } else {
            download(url, tmp.as_file())?;
        }
        verify(tmp.path())?;
        tmp.persist(&archive)?;
        Ok(archive)
    }

    pub(super) fn compile(
        &self,
        miss: &super::WaveMiss<'_>,
        work: &Path,
        out: &Path,
        prefix: &Path,
        sdk: Option<&Sdk>,
    ) -> io::Result<()> {
        let build = &miss.pkg.build;
        let inputs = &miss.inputs;
        if let Build::Forge(forge) = build {
            return forge.assemble(self, work, out);
        }
        if let Build::Linux(system) = build {
            return system.assemble(self, out);
        }
        let Some((url, hash)) = build.archive() else {
            return toolkit(miss, out);
        };
        let archive = File::open(self.fetch(url, hash)?)?;
        let mut builder = Builder::unpack(archive, work, inputs, sdk)?;
        let guest = if sdk.is_some() {
            Path::new("/work")
        } else {
            work
        };
        match build {
            Build::Configure(s) => {
                let staged = work.join("dest");
                let mut configure = Command::new("./configure");
                if sdk.is_some() {
                    Sdk::drivers(work)?;
                    configure
                        .env("CC", "/work/drivers/gcc")
                        .env("CXX", "/work/drivers/g++")
                        .env("LDFLAGS", "-static");
                }
                let prefix = if s.fixed_prefix || sdk.is_some() {
                    configure.env("CFLAGS", "-O2 -g0");
                    Path::new("/usr")
                } else {
                    prefix
                };
                configure
                    .args(&s.configure)
                    .args(["--disable-shared", "--enable-static"])
                    .arg(format!("--prefix={}", prefix.display()));
                builder.run(&mut configure)?;
                builder.make()?;
                builder.run(
                    Command::new("make")
                        .arg(format!("DESTDIR={}", guest.join("dest").display()))
                        .arg("install"),
                )?;
                fs::rename(
                    staged.join(prefix.strip_prefix("/").map_err(Error::other)?),
                    out,
                )?;
            }
            Build::CMake(s) => builder.project(s, guest, out, false)?,
            Build::Meson(s) => builder.project(s, guest, out, true)?,
            Build::Node(s) => {
                builder.npm(self, miss)?;
                builder.script(s, guest, out, "node")?;
            }
            Build::Python(s) => builder.script(s, guest, out, "python3")?,
            Build::Make(s) => builder.make_files(s, out)?,
            Build::Cargo(s) => builder.cargo(s, guest, out, self.offline)?,
            Build::Go(s) => builder.go(self, miss, s, guest, out)?,
            Build::Toolkit | Build::Linux(_) | Build::Forge(_) => {
                return Err(Error::other("unexpected toolkit archive"));
            }
        }
        if sdk.is_some() {
            builder.run(
                Command::new("/bin/bash")
                    .args(["-c", include_str!("check-static"), "check-static"])
                    .arg(guest.join(out.strip_prefix(work).map_err(Error::other)?)),
            )?;
        }
        Ok(())
    }
}

struct Builder<'a> {
    sdk: Option<&'a Sdk>,
    work: &'a Path,
    inputs: &'a [PathBuf],
    source: PathBuf,
    log: File,
    include: std::ffi::OsString,
    lib: std::ffi::OsString,
    pkg_config: std::ffi::OsString,
    prefixes: std::ffi::OsString,
}

impl<'a> Builder<'a> {
    fn unpack(
        archive: File,
        work: &'a Path,
        inputs: &'a [PathBuf],
        sdk: Option<&'a Sdk>,
    ) -> io::Result<Self> {
        let src = work.join("source");
        tar::Archive::new(crate::source_reader(archive)?).unpack(&src)?;
        let dirs = fs::read_dir(src)?.collect::<io::Result<Vec<_>>>()?;
        let [dir] = dirs.as_slice() else {
            return Err(Error::other("expected a single source directory"));
        };
        if !dir.file_type()?.is_dir() {
            return Err(Error::other("invalid source directory"));
        }
        let log = File::options()
            .create_new(true)
            .write(true)
            .read(true)
            .open(work.join("build.log"))?;
        let paths = |sub: &str| {
            env::join_paths(inputs.iter().enumerate().map(|(i, p)| {
                if sdk.is_some() {
                    PathBuf::from(format!("/inputs/{i}/{sub}"))
                } else {
                    p.join(sub)
                }
            }))
            .map_err(Error::other)
        };
        Ok(Self {
            work,
            inputs,
            sdk,
            source: dir.path(),
            log,
            include: paths("include")?,
            lib: paths("lib")?,
            pkg_config: paths("lib/pkgconfig")?,
            prefixes: paths("")?,
        })
    }

    fn go(
        &mut self,
        store: &Store,
        miss: &super::WaveMiss<'_>,
        spec: &crate::plan::Module,
        guest: &Path,
        out: &Path,
    ) -> io::Result<()> {
        fs::create_dir_all(out.join("bin"))?;
        let mut go = if let Some(index) = miss
            .pkg
            .dependencies
            .iter()
            .position(|name| name == "go-toolchain")
        {
            if self.sdk.is_none() {
                return Err(Error::other(
                    "building with go-toolchain requires the native SDK",
                ));
            }
            let root = format!("/inputs/{index}/lib/go");
            let mut cmd = Command::new(format!("{root}/bin/go"));
            cmd.env("GOROOT", root);
            cmd
        } else {
            Command::new("go")
        };
        if !spec.directory.is_empty() {
            go.arg("-C").arg(&spec.directory);
        }
        if !spec.proxy.is_empty() {
            for (name, hash) in &spec.proxy {
                let input = store.fetch(&crate::plan::Module::proxy_url(name), hash)?;
                let dest = self.work.join("proxy").join(name);
                fs::create_dir_all(super::parent(&dest))?;
                fs::copy(input, &dest)?;
                let version = dest
                    .file_stem()
                    .and_then(|v| v.to_str())
                    .ok_or_else(|| Error::other("missing Go module version"))?;
                fs::write(
                    dest.with_extension("info"),
                    serde_json::json!({"Version": version}).to_string(),
                )?;
            }
            go.env("GOPROXY", format!("file://{}/proxy", guest.display()))
                .env("GOSUMDB", "off");
        } else if store.offline && self.sdk.is_none() {
            go.env("GOPROXY", "off");
        }
        go.args([
            "build",
            "-mod=readonly",
            "-trimpath",
            "-buildvcs=false",
            "-ldflags",
            &spec.ldflags,
            "-o",
        ])
        .arg(
            guest
                .join(out.strip_prefix(self.work).map_err(Error::other)?)
                .join("bin")
                .join(&spec.binary),
        )
        .arg(".")
        .env("CGO_ENABLED", "0")
        .env("GOWORK", "off")
        .env("GOTMPDIR", guest)
        .env("GOTOOLCHAIN", "local");
        self.run(&mut go)
    }

    fn cargo(
        &mut self,
        s: &crate::plan::Crate,
        guest: &Path,
        out: &Path,
        offline: bool,
    ) -> io::Result<()> {
        if self.sdk.is_some() {
            Sdk::vendor_config(self.work)?;
        }
        let mut cargo = Command::new("cargo");
        cargo
            .args([
                "build",
                "--locked",
                "--release",
                "--bin",
                &s.binary,
                "--target-dir",
            ])
            .arg(guest.join("target"))
            .env("CARGO_PROFILE_RELEASE_STRIP", "symbols");
        let mut target = self.work.join("target");
        if self.sdk.is_some() {
            let triple = "x86_64-unknown-linux-gnu";
            cargo.args(["--target", triple]);
            target.push(triple);
        }
        if !s.features.is_empty() {
            cargo.arg("--features").arg(s.features.join(","));
        }
        if offline || self.sdk.is_some() {
            cargo.arg("--offline");
        }
        self.run(&mut cargo)?;
        fs::create_dir_all(out.join("bin"))?;
        fs::copy(
            target.join("release").join(&s.binary),
            out.join("bin").join(&s.binary),
        )?;
        Ok(())
    }

    fn tool(&self) -> io::Result<&Path> {
        self.inputs
            .first()
            .map(PathBuf::as_path)
            .ok_or_else(|| Error::other("missing tool dependency"))
    }

    fn project(
        &mut self,
        spec: &crate::plan::Project,
        guest: &Path,
        out: &Path,
        meson: bool,
    ) -> io::Result<()> {
        let build = guest.join("build");
        let dest = guest.join("dest");
        let jobs = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8)
            .to_string();
        if self.sdk.is_some() {
            Sdk::drivers(self.work)?;
        }
        if meson {
            let program = if self.sdk.is_some() {
                PathBuf::from("/inputs/0/bin/meson")
            } else {
                self.tool()?.join("bin/meson")
            };
            self.run(
                Command::new(&program)
                    .arg("setup")
                    .arg(&build)
                    .args(&spec.configure)
                    .args([
                        "--prefix=/usr",
                        "--libdir=lib",
                        "--buildtype=release",
                        "--default-library=static",
                        "--wrap-mode=nodownload",
                    ]),
            )?;
            self.run(
                Command::new(&program)
                    .args(["compile", "-j", &jobs, "-C"])
                    .arg(&build),
            )?;
            self.run(
                Command::new(&program)
                    .args(["install", "--no-rebuild", "-C"])
                    .arg(&build)
                    .env("DESTDIR", &dest),
            )?;
        } else {
            let mut configure = Command::new("cmake");
            configure
                .args(["-S", ".", "-B"])
                .arg(&build)
                .args([
                    "-G",
                    "Ninja",
                    "-DCMAKE_BUILD_TYPE=Release",
                    "-DBUILD_SHARED_LIBS=OFF",
                ])
                .args(&spec.configure)
                .args([
                    "-DCMAKE_INSTALL_PREFIX=/usr",
                    "-DCMAKE_INSTALL_LIBDIR=lib",
                    "-DFETCHCONTENT_FULLY_DISCONNECTED=ON",
                ]);
            if self.sdk.is_some() {
                configure.args([
                    "-DCMAKE_C_COMPILER=/work/drivers/gcc",
                    "-DCMAKE_CXX_COMPILER=/work/drivers/g++",
                    "-DCMAKE_EXE_LINKER_FLAGS=-static",
                ]);
            }
            if !self.inputs.is_empty() {
                configure.env("CMAKE_PREFIX_PATH", &self.prefixes);
            }
            self.run(&mut configure)?;
            self.run(
                Command::new("cmake")
                    .arg("--build")
                    .arg(&build)
                    .args(["--parallel", &jobs]),
            )?;
            self.run(
                Command::new("cmake")
                    .arg("--install")
                    .arg(&build)
                    .env("DESTDIR", &dest),
            )?;
        }
        fs::rename(self.work.join("dest/usr"), out)
            .map_err(|e| Error::other(format!("expected an install target under /usr: {e}")))
    }

    fn npm(&mut self, store: &Store, miss: &super::WaveMiss<'_>) -> io::Result<()> {
        let Some(index) = miss.pkg.dependencies.iter().position(|name| name == "npm") else {
            if super::npm::needs_npm(&self.source)? {
                return Err(Error::other(
                    "this Node.js project needs npm. Add npm after nodejs in the recipe dependencies",
                ));
            }
            return Ok(());
        };
        if self.sdk.is_none() {
            return Err(Error::other(
                "locked npm and binding.gyp builds require the native SDK",
            ));
        }
        let modules = format!("/inputs/{index}/lib/lithra-apps/npm/source");
        let pins = if let Some(lock) = miss.pkg.catalog_lock().map_err(Error::other)? {
            fs::write(self.work.join("catalog-lock.json"), lock)?;
            super::npm::parse(lock)?
        } else {
            super::npm::from_dir(&self.source)?
        };
        let mut files = Vec::new();
        for (i, pin) in pins.iter().enumerate() {
            let path = store.fetch(&pin.url, &pin.hash)?;
            let name = format!("npm-{i}.tgz");
            fs::copy(path, self.work.join(&name))?;
            files.push((name, &pin.hash));
        }
        fs::write(self.work.join("inputs.json"), serde_json::to_vec(&files)?)?;
        fs::write(self.work.join("npm.cjs"), include_str!("npm.cjs"))?;
        let command = |step: &str| {
            let mut cmd = Command::new("/inputs/0/bin/node");
            cmd.args(["/work/npm.cjs", &modules, step])
                .env("PATH", "/inputs/0/bin:/out/modern/bin:/usr/bin");
            cmd
        };
        self.run(&mut command("install"))?;
        if self.work.join("addons.json").exists() {
            let (url, hash) = miss
                .plan
                .packages
                .iter()
                .find(|p| p.name == "nodejs")
                .and_then(|p| p.build.archive())
                .ok_or_else(|| Error::other("missing Node.js source for addon headers"))?;
            super::npm::headers(&store.fetch(url, hash)?, &self.work.join("headers"))?;
            self.run(&mut command("compile"))?;
        }
        Ok(())
    }

    fn script(
        &mut self,
        spec: &crate::plan::Script,
        guest: &Path,
        out: &Path,
        interpreter: &str,
    ) -> io::Result<()> {
        let runtime = self.tool()?;
        let root = self.source.canonicalize()?;
        let app = out.join("lib/lithra-apps").join(&spec.binary);
        fs::create_dir_all(out.join("bin"))?;
        let bin = format!("bin/{interpreter}");
        copy_member(&runtime.join(&bin), &app.join(&bin), runtime)?;
        if interpreter == "python3" {
            merge(&runtime.join("lib"), &app.join("lib"), runtime)?;
        }
        let source = app.join("source");
        merge_if(&root, &source, &root, &|path| {
            path.file_name().is_none_or(|name| name != "__pycache__")
                && path.extension().is_none_or(|ext| ext != "pyc")
                && (path.parent() != Some(&root)
                    || spec.files.is_empty()
                    || spec.files.iter().any(|name| path == root.join(name)))
        })?;
        for file in &spec.files {
            if !source.join(file).try_exists()? {
                return Err(Error::other(format!("missing script input {file}")));
            }
        }
        if !source.join(&spec.entry).is_file() {
            return Err(Error::other(format!("missing script entry {}", spec.entry)));
        }
        if interpreter == "node" {
            check_modules(&source)?;
        }
        fs::write(app.join("entry"), &spec.entry)?;
        fs::write(self.work.join("launch.c"), include_str!("launch.c"))?;
        let target = guest
            .join(out.strip_prefix(self.work).map_err(Error::other)?)
            .join("bin")
            .join(&spec.binary);
        // macOS has no static libc and its linker ignores -s.
        let flags: &[&str] = if cfg!(target_os = "macos") {
            &["-Os"]
        } else {
            &["-static", "-Os", "-s"]
        };
        self.run(
            Command::new("cc")
                .args(flags)
                .arg(format!("-DINTERPRETER=\"{interpreter}\""))
                .arg(guest.join("launch.c"))
                .arg("-o")
                .arg(target),
        )
    }

    fn make_files(&mut self, spec: &crate::plan::Makefile, out: &Path) -> io::Result<()> {
        if self.sdk.is_some() {
            Sdk::drivers(self.work)?;
        }
        if let Some((program, args)) = spec.prepare.split_first() {
            self.run(Command::new(program).args(args))?;
        }
        if !spec.configure.is_empty() {
            self.run(Command::new("./configure").args(&spec.configure))?;
        }
        let jobs = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8);
        self.run(
            Command::new("make")
                .arg(format!("-j{jobs}"))
                .args(&spec.args),
        )?;
        if let Some((program, args)) = spec.finish.split_first() {
            self.run(Command::new(program).args(args))?;
        }
        let root = self.source.canonicalize()?;
        for (dest, source) in &spec.files {
            let from = self
                .source
                .join(source)
                .canonicalize()
                .map_err(|e| Error::other(format!("make output {source}: {e}")))?;
            if !from.starts_with(&root) || from == root {
                return Err(Error::other(format!(
                    "make output outside source: {source}"
                )));
            }
            let target = out.join(dest);
            if from.is_dir() {
                merge(&from, &target, &root)?;
            } else if from.is_file() && !target.try_exists()? {
                fs::create_dir_all(super::parent(&target))?;
                fs::copy(from, target)?;
            } else {
                return Err(Error::other(format!(
                    "invalid or duplicate make output {dest}"
                )));
            }
        }
        Ok(())
    }

    fn make(&mut self) -> io::Result<()> {
        let jobs = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8);
        self.run(Command::new("make").arg(format!("-j{jobs}")))
    }

    fn run(&mut self, cmd: &mut Command) -> io::Result<()> {
        use io::{Read, Seek};
        let name = cmd.get_program().to_string_lossy().into_owned();
        cmd.current_dir(&self.source)
            // Archive builds must never report the enclosing project as their own revision.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.source
                    .parent()
                    .ok_or_else(|| Error::other("missing source parent"))?,
            )
            .env("CPATH", &self.include)
            .env("LIBRARY_PATH", &self.lib)
            .env("PKG_CONFIG_PATH", &self.pkg_config);
        let mut isolated;
        let cmd = if let Some(sdk) = self.sdk {
            cmd.env_remove("GIT_CEILING_DIRECTORIES");
            isolated = sdk.command(self.work, self.inputs, &self.source, cmd)?;
            &mut isolated
        } else {
            cmd
        };
        cmd.stdout(Stdio::from(self.log.try_clone()?))
            .stderr(Stdio::from(self.log.try_clone()?));
        let status = cmd
            .status()
            .map_err(|e| Error::other(format!("{name}: {e}")))?;
        if status.success() {
            return Ok(());
        }
        let start = self.log.metadata()?.len().saturating_sub(4096);
        self.log.seek(io::SeekFrom::Start(start))?;
        let mut tail = Vec::new();
        self.log.read_to_end(&mut tail)?;
        Err(Error::other(format!(
            "{name}: {status}\n{}",
            String::from_utf8_lossy(&tail)
        )))
    }
}

// Never resolve through a host npm installation or run install hooks.
fn check_modules(source: &Path) -> io::Result<()> {
    use std::io::Read as _;
    let file = File::open(source.join("package.json"))?;
    let manifest: serde_json::Value = serde_json::from_reader(file.take(1024 * 1024))?;
    if let Some(deps) = manifest.get("dependencies") {
        let deps = deps
            .as_object()
            .ok_or_else(|| Error::other("expected an object for package.json dependencies"))?;
        for name in deps.keys() {
            if manifest
                .get("optionalDependencies")
                .is_some_and(|optional| optional.get(name).is_some())
            {
                continue;
            }
            if name.split('/').any(|part| matches!(part, "" | "." | ".."))
                || !source
                    .join("node_modules")
                    .join(name)
                    .join("package.json")
                    .is_file()
            {
                return Err(Error::other(format!(
                    "missing Node.js dependency {name:?}. Include it in node_modules in the source archive"
                )));
            }
        }
    }
    Ok(())
}

fn toolkit(miss: &super::WaveMiss<'_>, out: &Path) -> io::Result<()> {
    for input in &miss.inputs {
        // Preserve relocatable runtime data while leaving build headers and
        // static archives out of the development environment.
        for sub in [
            "bin",
            "share/man",
            "share/git-core",
            "share/bison",
            "lib/lithra-apps",
            "lib/python3.13",
        ] {
            if input.join(sub).try_exists()? {
                merge(&input.join(sub), &out.join(sub), input)?;
            }
        }
        // CMake finds its modules by version relative to the installed binary.
        let share = input.join("share");
        if share.is_dir() {
            for item in fs::read_dir(share)? {
                let item = item?;
                if item.file_name().to_string_lossy().starts_with("cmake-")
                    && item.file_type()?.is_dir()
                {
                    merge(
                        &item.path(),
                        &out.join("share").join(item.file_name()),
                        input,
                    )?;
                }
            }
        }
        let stdlib = "lib/python313.zip";
        if input.join(stdlib).try_exists()? {
            copy_member(&input.join(stdlib), &out.join(stdlib), input)?;
        }
    }
    if !out.join("bin").is_dir() {
        return Err(Error::other("toolkit has no executables"));
    }
    let selection = miss.plan.selection(&miss.pkg.name);
    share_node(out, selection.node_commands())
}

// Individual packages carry their runtime. A toolkit needs only one copy
// per distinct executable. A Node-API addon must retain the exact binary.
fn share_node<'a>(out: &Path, commands: impl Iterator<Item = &'a str>) -> io::Result<()> {
    use std::{collections::BTreeMap, os::unix::fs::PermissionsExt as _};
    let mut private = commands
        .map(|name| Path::new("lib/lithra-apps").join(name).join("bin/node"))
        .filter(|p| out.join(p).is_file())
        .collect::<Vec<_>>();
    if private.is_empty() {
        return Ok(());
    }
    private.sort();
    private.dedup();
    let mut seen = BTreeMap::new();
    let public = PathBuf::from("bin/node");
    if out.join(&public).is_file() {
        private.insert(0, public);
    }
    for rel in private {
        let path = out.join(&rel);
        let mode = path.metadata()?.permissions().mode();
        let mut hash = blake3::Hasher::new();
        hash.update_reader(File::open(&path)?)?;
        let key = (mode, *hash.finalize().as_bytes());
        if let Some(first) = seen.get(&key) {
            fs::remove_file(&path)?;
            super::symlink(Path::new("../../../..").join(first), path)?;
        } else {
            seen.insert(key, rel);
        }
    }
    Ok(())
}

fn copy_member(src: &Path, target: &Path, root: &Path) -> io::Result<()> {
    if target.try_exists()? {
        return Err(Error::other(format!(
            "toolkit collision at {}",
            target.display()
        )));
    }
    let file = src.canonicalize()?;
    if !file.starts_with(root) || !file.is_file() {
        return Err(Error::other("invalid toolkit member"));
    }
    fs::create_dir_all(super::parent(target))?;
    fs::copy(file, target)?;
    Ok(())
}

fn merge(src: &Path, dest: &Path, root: &Path) -> io::Result<()> {
    merge_if(src, dest, root, &|_| true)
}

fn merge_if(
    src: &Path,
    dest: &Path,
    root: &Path,
    include: &dyn Fn(&Path) -> bool,
) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for item in fs::read_dir(src)? {
        let item = item?;
        if !include(&item.path()) {
            continue;
        }
        let target = dest.join(item.file_name());
        if item.file_type()?.is_dir() {
            merge_if(&item.path(), &target, root, include)?;
        } else {
            copy_member(&item.path(), &target, root)?;
        }
    }
    Ok(())
}

impl Store {
    /// Write an initramfs containing the verified inputs needed for an offline rebuild.
    ///
    /// # Errors
    /// Requires one Linux recipe and a new filename. Binary images need a static CLI.
    pub fn seed(&self, plan: &crate::Plan, file: &Path) -> io::Result<()> {
        self.check_destination(file)?;
        let [pkg] = plan.packages.as_slice() else {
            return Err(Error::other("expected a single Linux image recipe"));
        };
        let tmp = tempfile::NamedTempFile::new_in(super::parent(file))?;
        match &pkg.build {
            Build::Forge(forge) => forge.write_seed(self, &self.realize(plan)?, tmp.as_file())?,
            Build::Linux(system) => {
                if !cfg!(all(
                    target_arch = "x86_64",
                    target_os = "linux",
                    target_env = "musl",
                    target_feature = "crt-static"
                )) {
                    return Err(Error::other(
                        "seed requires the static x86_64-unknown-linux-musl CLI (mise run build-static)",
                    ));
                }
                system.write_seed(self, &self.realize(plan)?, tmp.as_file())?;
            }
            _ => return Err(Error::other("expected a Linux image recipe")),
        }
        tmp.persist_noclobber(file)?;
        Ok(())
    }
}
