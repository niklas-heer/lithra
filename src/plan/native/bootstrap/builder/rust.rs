//! Move from the static musl checkpoint to a compiler-free glibc machine.
use super::super::{BootstrapSource, CWD, RenameFlags, Store, parent, renameat_with};
use super::{Error, Input, Path, Tree, fs, inputs, io};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Stdio;

fn snapshot(project: &Path, work: &Path) -> io::Result<()> {
    let source = work.join("project");
    fs::create_dir(&source)?;
    for file in ["Cargo.toml", "Cargo.lock", "LICENSE"] {
        let path = project.join(file);
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            return Err(Error::other(format!("missing project file {file}")));
        }
        Input::Project.copy_file(&path, &source.join(file))?;
    }
    for name in ["src", "benches", "examples"] {
        Input::Project.copy_tree(&project.join(name), &source.join(name))?;
    }
    let recipe = work.join("root/recipe");
    Input::Project.copy_tree(&project.join("scripts/seed"), &recipe)?;
    fs::copy(
        source.join("src/plan/forge/bootstrap"),
        recipe.join("root/bootstrap"),
    )?;
    Ok(())
}

impl Store {
    /// Build a disconnected Rust build machine from a trusted source checkout.
    ///
    /// # Errors
    /// Fails for missing inputs, unsupported starting points or failed build checks.
    pub fn rust_builder(
        cache: &Path,
        offline: bool,
        out: Option<&Path>,
        source: BootstrapSource<'_>,
        project: Option<&Path>,
    ) -> io::Result<()> {
        if matches!(source, BootstrapSource::Machine(_)) {
            return Err(Error::other(
                "rust-builder starts from hex0, --from-tinycc or --from-gcc",
            ));
        }
        let Some(out) = out else {
            inputs(cache, offline, "rust-builder", None)?;
            println!("Verified Rust builder sources.");
            return Ok(());
        };
        let project = project.ok_or_else(|| Error::other("rust-builder needs --project DIR"))?;
        if out.try_exists()? || out.is_symlink() {
            return Err(Error::other("bootstrap destination already exists"));
        }
        fs::create_dir_all(parent(out))?;
        let temp = tempfile::tempdir_in(parent(out))?;
        let dir = temp.path();
        let tree = Tree(dir);
        for name in ["src", "benches", "examples", "scripts/seed"] {
            if dir
                .canonicalize()?
                .starts_with(project.join(name).canonicalize()?)
            {
                return Err(Error::other(
                    "choose a destination outside the project inputs",
                ));
            }
        }
        let work = dir.join("work");
        fs::create_dir(&work)?;
        snapshot(project, &work)?;
        if let BootstrapSource::Gcc(gcc) = source {
            if dir.canonicalize()?.starts_with(gcc.canonicalize()?) {
                return Err(Error::other(
                    "choose a destination outside the input directory",
                ));
            }
            tree.load_gcc(gcc)?;
            inputs(cache, offline, "rust-builder", Some(dir))?;
        } else {
            inputs(cache, offline, "rust-builder", Some(dir))?;
            let checkpoint = dir.join("checkpoint");
            Self::bootstrap_from(&dir.join("sources"), true, Some(&checkpoint), source, "gcc")?;
            tree.load_gcc(&checkpoint)?;
            fs::remove_dir_all(checkpoint)?;
        }
        tree.kernel()?;
        tree.glibc()?;
        let machine = dir.join("machine");
        let probe = tempfile::tempdir_in(dir)?;
        let test = Tree(probe.path());
        eprintln!("Checking the Rust builder from hex0");
        test.rebuild(&machine, &machine.join("root/sources"), "tinycc")?;
        test.verify_output()?;
        tree.pack()?;
        renameat_with(CWD, machine, CWD, out, RenameFlags::NOREPLACE)?;
        println!("Published Rust builder in {}", out.display());
        Ok(())
    }
}

impl Tree<'_> {
    fn glibc(&self) -> io::Result<()> {
        let work = self.0.join("work");
        fs::write(work.join("runtime"), include_str!("runtime"))?;
        let status = self
            .inside("/build")
            .args(["/usr/bin/bash", "/build/runtime"])
            .status()?;
        if !status.success() {
            return Err(Error::other(format!("glibc bootstrap failed ({status})")));
        }
        let machine = self.0.join("machine");
        let root = machine.join("root");
        fs::create_dir(&machine)?;
        fs::rename(work.join("root"), &root)?;
        fs::rename(work.join("boot"), machine.join("boot"))?;
        fs::copy(machine.join("boot/config"), root.join("recipe/root/config"))?;
        symlink("work/src", root.join("build"))?;
        symlink("work/out", root.join("out"))?;
        let sources = self.0.join("sources");
        for name in ["alt", "tinycc", "musl"] {
            fs::copy(sources.join(name), root.join("sources").join(name))?;
        }
        fs::copy(root.join("recipe/root/init"), root.join("init"))?;
        fs::set_permissions(root.join("init"), fs::Permissions::from_mode(0o755))?;
        self.tools(&machine)
    }

    fn tools(&self, machine: &Path) -> io::Result<()> {
        let root = machine.join("root");
        let sources = self.0.join("sources");
        for item in fs::read_dir(&sources)? {
            let item = item?;
            let key = item.file_name();
            if let Some((_, name)) = key.to_string_lossy().split_once('-') {
                fs::hard_link(item.path(), sources.join(name))?;
            }
        }
        let math = tempfile::tempdir_in(self.0)?;
        fs::write(math.path().join("math"), include_str!("math"))?;
        self.compile(&root, &self.0.join("out/compiler"), math.path(), "math")?;
        let compiler = tempfile::tempdir_in(self.0)?;
        let check = Tree(compiler.path());
        check.rebuild(machine, &sources, "gcc")?;
        check.verify_output()?;
        let work = tempfile::tempdir_in(self.0)?;
        fs::write(work.path().join("finish"), include_str!("finish"))?;
        fs::rename(self.0.join("work/project"), work.path().join("project"))?;
        self.compile(
            &root,
            &compiler.path().join("out/modern"),
            work.path(),
            "finish",
        )?;
        let status = crate::isolate_command()
            .env_clear()
            .arg("--ro-bind")
            .arg(&root)
            .args([
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--setenv",
                "PATH",
                "/usr/bin",
                "--setenv",
                "target",
                "rust",
                "--chdir",
                "/tmp",
                "--",
                "/bin/bash",
                "-eu",
                "/recipe/root/check",
            ])
            .stdin(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(Error::other(format!(
                "Rust builder check failed ({status})"
            )));
        }
        Ok(())
    }

    fn compile(&self, root: &Path, compiler: &Path, work: &Path, script: &str) -> io::Result<()> {
        let status = crate::isolate_command()
            .env_clear()
            .arg("--bind")
            .arg(root)
            .args(["/", "--ro-bind"])
            .arg(compiler)
            .args(["/compiler", "--ro-bind"])
            .arg(self.0.join("sources"))
            .args(["/sources", "--bind"])
            .arg(work)
            .args([
                "/work",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--chdir",
                "/work",
                "--setenv",
                "PATH",
                "/usr/bin",
                "--",
                "/bin/bash",
                script,
            ])
            .stdin(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(Error::other(format!("Rust tools failed ({status})")));
        }
        if root.join("compiler").exists() {
            fs::remove_dir(root.join("compiler"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_modes_depend_only_on_the_git_executable_bit() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("checkout");
        let copy = temp.path().join("snapshot");
        fs::create_dir(&source).unwrap();
        let files = [("lock", 0o600, 0o644), ("script", 0o775, 0o755)];
        for (name, mode, _) in files {
            fs::write(source.join(name), name).unwrap();
            fs::set_permissions(source.join(name), fs::Permissions::from_mode(mode)).unwrap();
        }
        Input::Project.copy_tree(&source, &copy).unwrap();
        for (name, mode, expected) in files {
            for (dir, bits) in [(&source, mode), (&copy, expected)] {
                let permissions = fs::metadata(dir.join(name)).unwrap().permissions();
                assert_eq!(permissions.mode() & 0o777, bits);
            }
        }
    }
}
