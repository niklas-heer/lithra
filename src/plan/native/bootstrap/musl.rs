//! Translate the pinned musl header rules and select architecture overrides.
//! The temporary runtime is never installed. Both full passes use pristine sources.
use super::{Error, FLAGS, MANIFEST, Path, Tree, executable, fs, io, verify};
use std::{collections::BTreeMap, fmt::Write as _};

fn alltypes(input: &str) -> io::Result<String> {
    let mut result = String::new();
    for line in input.lines() {
        let (kind, rest) = line.split_once(' ').unwrap_or(("", line));
        let name = match kind {
            "TYPEDEF" => rest
                .rsplit_once(' ')
                .and_then(|(_, v)| v.strip_suffix(';'))
                .map(str::to_owned),
            "STRUCT" | "UNION" => rest
                .split_once(' ')
                .map(|(v, _)| format!("{}_{v}", kind.to_lowercase())),
            _ => {
                result.push_str(line);
                result.push('\n');
                continue;
            }
        }
        .ok_or_else(|| Error::other("invalid musl type definition"))?;
        writeln!(
            result,
            "#if defined(__NEED_{name}) && !defined(__DEFINED_{name})\n\
            {} {rest}\n#define __DEFINED_{name}\n#endif\n",
            kind.to_lowercase()
        )
        .map_err(Error::other)?;
    }
    Ok(result)
}

fn files(dir: &Path) -> io::Result<Vec<String>> {
    fs::read_dir(dir)?
        .map(|e| {
            e?.file_name()
                .into_string()
                .map_err(|_| Error::other("unexpected file name"))
        })
        .collect()
}

fn headers(dir: &Path) -> io::Result<()> {
    let bits = dir.join("obj/include/bits");
    fs::create_dir_all(&bits)?;
    let mut types = String::new();
    for name in ["arch/x86_64/bits/alltypes.h.in", "include/alltypes.h.in"] {
        types.push_str(&alltypes(&fs::read_to_string(dir.join(name))?)?);
    }
    fs::write(bits.join("alltypes.h"), types)?;
    let mut calls = fs::read_to_string(dir.join("arch/x86_64/bits/syscall.h.in"))?;
    for line in calls.clone().lines().filter(|l| l.contains("__NR_")) {
        calls.push_str(&line.replacen("__NR_", "SYS_", 1));
        calls.push('\n');
    }
    fs::write(bits.join("syscall.h"), calls)?;
    fs::create_dir_all(dir.join("obj/src/internal"))?;
    fs::write(
        dir.join("obj/src/internal/version.h"),
        format!(
            "#define VERSION \"{}\"\n",
            fs::read_to_string(dir.join("VERSION"))?.trim()
        ),
    )?;
    let asm = dir.join("src/signal/x86_64/sigsetjmp.s");
    fs::write(&asm, fs::read_to_string(&asm)?.replace("@PLT", ""))
}

fn copy_headers(src: &Path, out: &Path) -> io::Result<()> {
    fs::create_dir_all(out)?;
    for item in files(src)? {
        let path = src.join(&item);
        if path.is_dir() {
            copy_headers(&path, &out.join(item))?;
        } else if path.extension().is_some_and(|ext| ext == "h") {
            fs::copy(path, out.join(item))?;
        }
    }
    Ok(())
}

fn objects(root: &Path) -> io::Result<Vec<(String, String)>> {
    let mut sources = BTreeMap::new();
    let mut dirs = files(&root.join("src"))?
        .into_iter()
        .map(|name| format!("src/{name}"))
        .collect::<Vec<_>>();
    dirs.push("src/malloc/mallocng".into());
    for dir in dirs {
        if dir == "src/complex" || !root.join(&dir).is_dir() {
            continue;
        }
        for sub in ["", "/x86_64"] {
            let path = format!("{dir}{sub}");
            if !root.join(&path).is_dir() || path == "src/math/x86_64" {
                continue;
            }
            for file in files(&root.join(&path))? {
                let Some((stem, ext)) = file.rsplit_once('.') else {
                    continue;
                };
                if ext == "c" || (!sub.is_empty() && matches!(ext, "s" | "S")) {
                    let obj = format!("obj/{path}/{stem}.o");
                    sources.insert(format!("{dir}/{stem}"), (obj, format!("{path}/{file}")));
                }
            }
        }
    }
    let mut pairs = sources.into_values().collect::<Vec<_>>();
    pairs.sort();
    Ok(pairs)
}

fn manifest(root: &Path, dir: &Path, entries: &mut BTreeMap<String, String>) -> io::Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let path = item.path();
        if item.file_type()?.is_dir() {
            manifest(root, &path, entries)?;
        } else if item.file_type()?.is_file() {
            let name = path
                .strip_prefix(root)
                .map_err(Error::other)?
                .display()
                .to_string();
            entries.insert(name, super::hash(&fs::read(path)?)?);
        } else {
            return Err(Error::other("unexpected file type in toolchain"));
        }
    }
    Ok(())
}

impl Tree<'_> {
    pub(super) fn headers(&self) -> io::Result<()> {
        for name in ["musl", "final"] {
            headers(&self.0.join(name))?;
        }
        let out = self.0.join("out/usr/include");
        copy_headers(&self.0.join("final/include"), &out)?;
        for name in ["arch/generic/bits", "arch/x86_64/bits", "obj/include/bits"] {
            copy_headers(&self.0.join("final").join(name), &out.join("bits"))?;
        }
        Ok(())
    }

    fn support(&self) -> io::Result<()> {
        let mut archive = String::from("-ar cr libtcc1.a");
        for file in [
            "builtin.c",
            "dsohandle.c",
            "libtcc1.c",
            "stdatomic.c",
            "va_list.c",
            "alloca.S",
            "atomic.S",
        ] {
            self.run(
                "tinycc",
                "../initial",
                &format!("-B. -I. -c lib/{file} -o {file}.o"),
            )?;
            write!(archive, " {file}.o").map_err(Error::other)?;
        }
        self.run("tinycc", "../initial", &archive)?;
        let dest = self.0.join("out/usr/lib/tcc");
        copy_headers(&self.0.join("tinycc/include"), &dest.join("include"))?;
        fs::copy(self.0.join("tinycc/libtcc1.a"), dest.join("libtcc1.a"))?;
        Ok(())
    }

    fn libc(&self, cc: &str, pairs: &[(String, String)]) -> io::Result<()> {
        const OPTIONS: &str = "-B../tinycc -std=c99 -ffreestanding -Wa,--noexecstack -D_XOPEN_SOURCE=700 \
            -I./arch/x86_64 -I./arch/generic -Iobj/src/internal -I./src/include \
            -I./src/internal -Iobj/include -I./include -O2 -fomit-frame-pointer \
            -fno-unwind-tables -fno-asynchronous-unwind-tables -ffunction-sections \
            -fdata-sections";
        let dir = self.0.join("final");
        for (src, name) in [
            ("crt1.c", "crt1"),
            ("x86_64/crti.s", "crti"),
            ("x86_64/crtn.s", "crtn"),
        ] {
            self.run(
                "final",
                cc,
                &format!("{OPTIONS} -DCRT -c -o {name}.o crt/{src}"),
            )?;
            fs::copy(
                dir.join(format!("{name}.o")),
                self.0.join(format!("out/usr/lib/{name}.o")),
            )?;
        }
        let mut args = String::from("-ar rc libc.a");
        for (obj, _) in pairs {
            fs::create_dir_all(super::parent(&dir.join(obj)))?;
            args.push(' ');
            args.push_str(obj);
        }
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for chunk in pairs.chunks(pairs.len().div_ceil(4).max(1)) {
                workers.push(scope.spawn(move || -> io::Result<()> {
                    for (obj, src) in chunk {
                        self.run("final", cc, &format!("{OPTIONS} -c -o {obj} {src}"))?;
                    }
                    Ok(())
                }));
            }
            for worker in workers {
                worker
                    .join()
                    .map_err(|_| Error::other("musl worker failed"))??;
            }
            Ok::<_, io::Error>(())
        })?;
        self.run("final", cc, &args)?;
        fs::rename(dir.join("libc.a"), self.0.join("out/usr/lib/libc.a"))
    }

    fn compiler(&self, cc: &str, out: &str) -> io::Result<()> {
        let lib = "../out/usr/lib";
        self.run(
            "tinycc",
            cc,
            &format!(
                "-B. -static -nostdinc -nostdlib -Iinclude -I../out/usr/include {FLAGS} \
                 -o ../{out} {lib}/crt1.o {lib}/crti.o tcc.c libtcc1.a {lib}/libc.a \
                 libtcc1.a {lib}/crtn.o"
            ),
        )?;
        executable(&self.0.join(out))
    }

    pub(super) fn finish(&self) -> io::Result<()> {
        self.support()?;
        let pairs = objects(&self.0.join("final"))?;
        fs::create_dir_all(self.0.join("out/usr/bin"))?;
        // The small bootstrap runtime has limited floating point conversion.
        // Recompile every object with the first full musl before publishing.
        for (cc, out) in [("../initial", "stage2"), ("../stage2", "out/usr/bin/tcc")] {
            eprintln!("Building musl and TinyCC with {cc}");
            self.libc(cc, &pairs)?;
            self.compiler(cc, out)?;
        }
        self.compiler("../out/usr/bin/tcc", "check")?;
        if fs::read(self.0.join("check"))? != fs::read(self.0.join("out/usr/bin/tcc"))? {
            return Err(Error::other("TinyCC did not reproduce itself"));
        }
        Ok(())
    }

    pub(super) fn verify_output(&self) -> io::Result<()> {
        let out = self.0.join("out");
        let mut entries = BTreeMap::new();
        let usr = out.join("usr");
        if !fs::symlink_metadata(&out)?.is_dir() || !fs::symlink_metadata(&usr)?.is_dir() {
            return Err(Error::other("expected real toolchain directories"));
        }
        manifest(&out, &usr, &mut entries)?;
        let mut text = String::new();
        for (name, digest) in entries {
            text.push_str(&digest);
            text.push_str("  ./");
            text.push_str(&name);
            text.push('\n');
        }
        verify(text.as_bytes(), MANIFEST, "TinyCC and musl manifest")
    }
}
