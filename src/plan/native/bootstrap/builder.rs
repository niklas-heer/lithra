//! Build the shell and the first GNU tools in a filesystem containing only
//! verified `TinyCC`, musl and sources. The bootstrap does not mount host /usr.
mod image;
mod rust;
use super::{Error, GzDecoder, Path, Tree, archive, checked, fs, io, unpack};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    os::unix::fs::PermissionsExt,
    process::Stdio,
};

pub(super) fn inputs(
    cache: &Path,
    offline: bool,
    stage: &str,
    work: Option<&Path>,
) -> io::Result<()> {
    if stage == "tinycc" {
        return Ok(());
    }
    if !offline {
        fs::create_dir_all(cache)?;
    }
    if let Some(dir) = work {
        fs::create_dir(dir.join("sources"))?;
    }
    for line in include_str!("builder/sources").lines() {
        let [required, hash, name, url] = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| Error::other("invalid builder source"))?;
        let needed = match stage {
            "tools" => required == "tools",
            "gcc4" => matches!(required, "tools" | "gcc4"),
            "gcc" => required != "builder",
            "kernel" => required == "builder" || name == "musl",
            "builder" | "rust-builder" => true,
            _ => return Err(Error::other("unknown builder stage")),
        };
        if !needed {
            continue;
        }
        let bytes = archive(cache, offline, hash, name, url)?;
        if let Some(dir) = work {
            if name == "tool-bzip2" && stage != "rust-builder" {
                unpack(GzDecoder::new(bytes.as_slice()), &dir.join("bzip2"))?;
            } else {
                fs::write(dir.join("sources").join(name), bytes)?;
            }
        }
    }
    if stage == "rust-builder" {
        for line in include_str!("builder/rust-sources").lines() {
            let [hash, name, url] = line
                .split_whitespace()
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| Error::other("invalid Rust builder source"))?;
            let bytes = archive(cache, offline, hash, name, url)?;
            if let Some(dir) = work {
                fs::write(dir.join("sources").join(name), bytes)?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum Input {
    Seed,
    Project,
    Checkpoint,
}

impl Input {
    fn copy_file(self, src: &Path, dest: &Path) -> io::Result<()> {
        fs::copy(src, dest)?;
        if matches!(self, Self::Project) {
            // Git tracks the executable bit, but checkout permissions depend on
            // the local umask and on how generated files were written.
            let executable = fs::metadata(dest)?.permissions().mode() & 0o100 != 0;
            let mode = if executable { 0o755 } else { 0o644 };
            fs::set_permissions(dest, fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }

    pub(super) fn copy_tree(self, src: &Path, dest: &Path) -> io::Result<()> {
        if !fs::symlink_metadata(src)?.is_dir() {
            return Err(Error::other("expected a bootstrap input directory"));
        }
        fs::create_dir_all(dest)?;
        if matches!(self, Self::Project) {
            fs::set_permissions(dest, fs::Permissions::from_mode(0o755))?;
        }
        for item in fs::read_dir(src)? {
            let item = item?;
            let path = dest.join(item.file_name());
            let kind = item.file_type()?;
            if kind.is_dir() {
                self.copy_tree(&item.path(), &path)?;
            } else if kind.is_file() {
                self.copy_file(&item.path(), &path)?;
            } else if matches!(self, Self::Checkpoint) && kind.is_symlink() {
                std::os::unix::fs::symlink(fs::read_link(item.path())?, path)?;
            } else {
                return Err(Error::other("unexpected file type in bootstrap input"));
            }
        }
        Ok(())
    }
}

// BusyBox normally needs a shell, sed and Make before it can build a shell,
// sed and Make. Read its embedded Kconfig and applet declarations directly.
#[derive(Default)]
struct Config {
    options: BTreeSet<String>,
    applets: String,
}
impl Config {
    fn scan(&mut self, dir: &Path) -> io::Result<()> {
        let mut files = fs::read_dir(dir)?
            .map(|e| e.map(|f| f.path()))
            .collect::<io::Result<Vec<_>>>()?;
        files.sort();
        for path in files {
            if path.is_dir() {
                self.scan(&path)?;
                continue;
            }
            if path.extension().is_none_or(|s| s != "c")
                && !path
                    .file_name()
                    .is_some_and(|s| s == "Config.in" || s == "Config.src")
            {
                continue;
            }
            let data = fs::read(&path)?;
            for line in String::from_utf8_lossy(&data).lines() {
                if let Some(decl) = line.strip_prefix("//applet:") {
                    self.applets.push_str(decl);
                    self.applets.push('\n');
                }
                if let Some(key) = line
                    .strip_prefix("//config:")
                    .unwrap_or(line)
                    .trim()
                    .strip_prefix("config ")
                    .and_then(|s| s.split_ascii_whitespace().next())
                {
                    self.options.insert(key.to_owned());
                }
            }
        }
        Ok(())
    }

    fn generate(&mut self, dir: &Path) -> io::Result<()> {
        self.scan(dir)?;
        let include = dir.join("include");
        let choices = include_str!("builder/options")
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect::<BTreeMap<_, _>>();
        let mut text = String::from("#define AUTOCONF_TIMESTAMP \"2024-01-01\"\n");
        for key in &self.options {
            let choice = choices.get(key.as_str());
            if let Some(value) = choice {
                writeln!(text, "#define CONFIG_{key} {value}").map_err(Error::other)?;
            }
            let yes = if choice.is_some() { "__VA_ARGS__" } else { "" };
            let no = if choice.is_none() { "__VA_ARGS__" } else { "" };
            writeln!(text,"#define ENABLE_{key} {}\n#define IF_{key}(...) {yes}\n#define IF_NOT_{key}(...) {no}",u8::from(choice.is_some())).map_err(Error::other)?;
        }
        fs::write(include.join("autoconf.h"), text)?;
        fs::write(
            include.join("applets.h"),
            fs::read_to_string(include.join("applets.src.h"))?
                .replace("\nINSERT\n", &format!("\n{}", self.applets)),
        )?;
        fs::write(
            include.join("common_bufsiz.h"),
            "enum { COMMON_BUFSIZE = 1024 };\nextern char bb_common_bufsiz1[];\n#define setup_common_bufsiz() ((void)0)\n",
        )?;
        fs::write(
            include.join("embedded_scripts.h"),
            "#define NUM_SCRIPTS 0\n",
        )?;
        for file in ["usage.h", "usage_compressed.h"] {
            fs::write(include.join(file), "")?;
        }
        // TinyCC understands packed structs but does not define __GNUC__.
        let platform = include.join("platform.h");
        fs::write(
            &platform,
            fs::read_to_string(&platform)?.replace(
                "#if !__GNUC_PREREQ(2,7)",
                "#if !defined(__TINYC__) && !__GNUC_PREREQ(2,7)",
            ),
        )
    }
}

impl Tree<'_> {
    fn inside(&self, dir: &str) -> std::process::Command {
        let mut cmd = crate::isolate_command();
        cmd.env_clear()
            .args(["--bind"])
            .arg(self.0.join("out"))
            .args(["/", "--bind"])
            .arg(self.0.join("work"))
            .args(["/build", "--ro-bind"])
            .arg(self.0.join("sources"))
            .args([
                "/sources",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--setenv",
                "PATH",
                "/usr/bin:/bin",
                "--chdir",
                dir,
                "--",
            ])
            .stdin(Stdio::null());
        cmd
    }

    fn command(&self, dir: &str, args: &str) -> io::Result<()> {
        checked(self.inside(dir).args(args.split_ascii_whitespace()), args)
    }

    fn busybox(&self) -> io::Result<()> {
        let work = self.0.join("work");
        fs::create_dir(&work)?;
        for dir in [
            "bin", "build", "proc", "dev", "tmp", "sources", "etc", "work", "sys",
        ] {
            fs::create_dir_all(self.0.join("out").join(dir))?;
        }
        fs::rename(self.0.join("bzip2"), work.join("bzip2"))?;
        self.command(
            "/build/bzip2",
            "/usr/bin/tcc -static -o /build/bunzip bzip2.c blocksort.c huffman.c \
             crctable.c randtable.c compress.c decompress.c bzlib.c",
        )?;
        fs::copy(
            self.0.join("sources/forge-busybox"),
            work.join("busybox.tar.bz2"),
        )?;
        self.command("/build", "./bunzip -d busybox.tar.bz2")?;
        let src = work.join("busybox");
        unpack(fs::File::open(work.join("busybox.tar"))?, &src)?;
        Config::default().generate(&src)?;
        let dir = "/build/busybox";
        self.command(
            dir,
            "/usr/bin/tcc -static -Iinclude applets/applet_tables.c -o tables",
        )?;
        self.command(
            dir,
            "./tables include/applet_tables.h include/NUM_APPLETS.h",
        )?;
        let mut command = self.inside(dir);
        command.args([
            "/usr/bin/tcc",
            "-static",
            "-Iinclude",
            "-Ilibbb",
            "-include",
            "include/autoconf.h",
            "-D_GNU_SOURCE",
            "-DNDEBUG",
            "-D_LARGEFILE_SOURCE",
            "-D_LARGEFILE64_SOURCE",
            "-D_FILE_OFFSET_BITS=64",
            "-DBB_VER=\"1.37.0\"",
            "-funsigned-char",
            "-o",
            "/bin/busybox",
        ]);
        checked(
            command.args(include_str!("builder/units").lines()),
            "compile BusyBox",
        )?;
        self.command(dir, "/bin/busybox --install -s /bin")
    }

    pub(super) fn builder(&self, stage: &str) -> io::Result<()> {
        eprintln!("Building bzip2 and BusyBox with the verified TinyCC seed");
        self.busybox()?;
        fs::write(self.0.join("work/build"), include_str!("builder/build"))?;
        let status = self
            .inside("/build")
            .args(["/bin/sh", "/build/build", stage])
            .status()?;
        if !status.success() {
            return Err(Error::other(format!("builder failed ({status})")));
        }
        if stage == "builder" {
            return self.image();
        }
        fs::create_dir(self.0.join("machine"))?;
        fs::rename(self.0.join("out"), self.0.join("machine/root"))
    }
}
