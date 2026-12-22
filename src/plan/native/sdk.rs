//! Mount a source-built Linux filesystem and declared inputs read-only.
use super::{Error, Path, PathBuf, Store, archive, cache, fs, io};
use std::{env, process::Command, sync::OnceLock};

pub(super) struct Sdk {
    dir: PathBuf,
    root: PathBuf,
    id: String,
    verified: OnceLock<()>,
}

pub(super) enum SdkMode {
    HostTools,
    Local(Sdk),
    IdentityOnly(String),
}

pub(super) fn validate_sdk_id(id: &str) -> io::Result<()> {
    let valid_chars = id.strip_prefix("blake3-").is_some_and(|rest| {
        rest.len() == 43
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    });
    if !valid_chars {
        return Err(Error::other("invalid native SDK digest"));
    }
    Ok(())
}

impl Store {
    /// Hash all files, modes and link targets in a native build filesystem.
    ///
    /// # Errors
    /// Fails if a required compiler is absent or the tree cannot be read.
    pub fn sdk_id(root: &Path) -> io::Result<String> {
        for name in [
            "out/modern/bin/gcc",
            "out/rust/bin/rustc",
            "out/rust/bin/cargo",
            "go/bin/go",
            "sdk/bin/make",
        ] {
            if !root.join(name).is_file() {
                return Err(Error::other(format!(
                    "incomplete native SDK: missing {name}"
                )));
            }
        }
        archive::sdk_checksum(root)
    }
}

impl Sdk {
    pub(super) fn open_at(dir: &Path) -> io::Result<Self> {
        let digest = fs::read_to_string(dir.join("digest")).map_err(|e| {
            Error::other(format!(
                "native SDK unavailable at {}: {e}. Set LITHRA_SDK to a directory prepared by lithra sdk, or configure a signed binary cache with lithra cache add",
                dir.display()
            ))
        })?;
        let id = digest.trim().to_owned();
        validate_sdk_id(&id)?;
        Ok(Self {
            dir: dir.canonicalize()?,
            root: dir.join("root").canonicalize()?,
            id,
            verified: OnceLock::new(),
        })
    }

    pub(super) fn open(store: &Path) -> io::Result<Option<Self>> {
        let path = env::var_os("LITHRA_SDK").map(PathBuf::from);
        if env::var_os("LITHRA_HOST_TOOLS").is_some_and(|v| v == "1") {
            if path.is_some() {
                return Err(Error::other(
                    "choose either LITHRA_SDK or LITHRA_HOST_TOOLS",
                ));
            }
            return Ok(None);
        }
        let dir = path.unwrap_or_else(|| store.join("sdk"));
        Self::open_at(&dir).map(Some)
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        if self.verified.get().is_none() {
            if Store::sdk_id(&self.root)? != self.id {
                return Err(Error::other("native SDK digest mismatch"));
            }
            let _ = self.verified.set(());
        }
        Ok(())
    }

    // Libtool can strip -static from both CC and LDFLAGS. Apply it in the
    // driver so the final link always requests the SDK's static libraries.
    pub(super) fn drivers(work: &Path) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        let bin = work.join("drivers");
        fs::create_dir(&bin)?;
        for (name, tool) in [
            ("cc", "gcc"),
            ("gcc", "gcc"),
            ("g++", "g++"),
            ("c++", "g++"),
        ] {
            let path = bin.join(name);
            fs::write(
                &path,
                format!("#!/bin/sh\nexec /out/modern/bin/{tool} \"$@\" -static\n"),
            )?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    }

    pub(super) fn vendor_config(work: &Path) -> io::Result<()> {
        fs::create_dir(work.join(".cargo"))?;
        // GCC was configured without shared libraries. Its unwinder lives in libgcc.a.
        fs::write(work.join(".cargo/libgcc_eh.a"), "INPUT(-lgcc)\n")?;
        fs::write(
            work.join(".cargo/config.toml"),
            r#"
[source.crates-io]
replace-with = "sources"
[source.sources]
directory = "/vendor"
"#,
        )
    }

    pub(super) fn command(
        &self,
        work: &Path,
        inputs: &[PathBuf],
        source: &Path,
        cmd: &Command,
    ) -> io::Result<Command> {
        self.verify()?;
        let mut launch = crate::isolate_command();
        launch
            .env_clear()
            .args([
                "--die-with-parent",
                "--new-session",
                "--unshare-all",
                "--clearenv",
                "--uid",
                "1000",
                "--gid",
                "1000",
                "--ro-bind",
            ])
            .arg(&self.root)
            .args([
                "/", "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--tmpfs", "/inputs",
                "--bind",
            ])
            .arg(work)
            .arg("/work");
        for (index, input) in inputs.iter().enumerate() {
            launch
                .arg("--ro-bind")
                .arg(input)
                .arg(format!("/inputs/{index}"));
        }
        for (key, value) in [
            (
                "PATH",
                "/work/drivers:/out/modern/bin:/out/rust/bin:/go/bin:/usr/bin",
            ),
            ("HOME", "/tmp"),
            ("TMPDIR", "/tmp"),
            ("LC_ALL", "C"),
            ("TZ", "UTC"),
            ("SOURCE_DATE_EPOCH", "1704067200"),
            ("CARGO_HOME", "/tmp/cargo"),
            ("CARGO_NET_OFFLINE", "true"),
            ("CARGO_BUILD_JOBS", "4"),
            (
                "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
                "-C target-feature=+crt-static -L native=/work/.cargo",
            ),
            ("LIBZ_SYS_STATIC", "1"),
            ("GOPROXY", "file:///proxy"),
            ("GOSUMDB", "off"),
            ("GOMAXPROCS", "4"),
            ("GOROOT", "/go"),
            ("GOPATH", "/tmp/gopath"),
            ("GOCACHE", "/tmp/go-cache"),
        ] {
            launch.args(["--setenv", key, value]);
        }
        for (key, value) in cmd.get_envs() {
            if let Some(value) = value {
                launch.arg("--setenv").arg(key).arg(value);
            }
        }
        let dir = source.strip_prefix(work).map_err(Error::other)?;
        launch
            .arg("--chdir")
            .arg(Path::new("/work").join(dir))
            .arg("--")
            .arg(cmd.get_program())
            .args(cmd.get_args());
        Ok(launch)
    }
}

impl SdkMode {
    pub(super) fn resolve(store: &Store) -> io::Result<Self> {
        let env_sdk = env::var_os("LITHRA_SDK").map(PathBuf::from);
        let env_sdk_id = env::var_os("LITHRA_SDK_ID");
        if env::var_os("LITHRA_HOST_TOOLS").is_some_and(|v| v == "1") {
            if env_sdk.is_some() {
                return Err(Error::other(
                    "choose either LITHRA_SDK or LITHRA_HOST_TOOLS",
                ));
            }
            if env_sdk_id.is_some() {
                return Err(Error::other(
                    "choose either LITHRA_SDK_ID or LITHRA_HOST_TOOLS",
                ));
            }
            return Ok(Self::HostTools);
        }
        let expected_env_id = match env_sdk_id {
            Some(raw) => {
                let text = raw
                    .to_str()
                    .ok_or_else(|| Error::other("LITHRA_SDK_ID must be valid UTF-8"))?
                    .trim()
                    .to_owned();
                validate_sdk_id(&text)?;
                Some(text)
            }
            None => None,
        };
        if let Some(path) = env_sdk {
            let sdk = Sdk::open_at(&path)?;
            if let Some(expected) = expected_env_id
                && sdk.id() != expected
            {
                return Err(Error::other(
                    "LITHRA_SDK_ID does not match LITHRA_SDK digest",
                ));
            }
            return Ok(Self::Local(sdk));
        }
        let local_dir = store.root.join("sdk");
        if local_dir.join("digest").try_exists()? || local_dir.try_exists()? {
            let sdk = Sdk::open_at(&local_dir)?;
            if let Some(expected) = expected_env_id
                && sdk.id() != expected
            {
                return Err(Error::other(
                    "LITHRA_SDK_ID does not match store SDK digest",
                ));
            }
            return Ok(Self::Local(sdk));
        }
        if let Some(id) = expected_env_id {
            return Ok(Self::IdentityOnly(id));
        }
        let effective = cache::load_effective_cache(&store.root)?;
        if let Some(id) = effective.sdk_id {
            return Ok(Self::IdentityOnly(id));
        }
        if !effective.caches.is_empty()
            && let Some(id) =
                cache::resolve_default_sdk_id(&effective.caches, &store.root, store.offline)?
        {
            return Ok(Self::IdentityOnly(id));
        }
        Err(Error::other(format!(
            "native SDK unavailable at {}. Set LITHRA_SDK to a directory prepared by lithra sdk, configure a signed binary cache with lithra cache add, or set LITHRA_HOST_TOOLS=1",
            local_dir.display()
        )))
    }

    pub(super) fn id(&self) -> Option<&str> {
        match self {
            Self::HostTools => None,
            Self::Local(sdk) => Some(sdk.id()),
            Self::IdentityOnly(id) => Some(id.as_str()),
        }
    }

    pub(super) const fn local(&self) -> Option<&Sdk> {
        match self {
            Self::Local(sdk) => Some(sdk),
            Self::HostTools | Self::IdentityOnly(_) => None,
        }
    }
}
