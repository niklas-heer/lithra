//! Signed native binary cache and opt-in verified SDK acquisition.
//!
//! Cache layout (local directory or HTTPS mirror):
//! - `entries/<store-key>.json` — signed package manifest
//! - `sdks/<sdk-id>.json` — signed SDK bundle manifest
//! - `sdks/default-<os>-<arch>.json` — signed default SDK pointer
//! - `blobs/<archive-blake3>.tar.gz` — content-addressed deterministic archive

use super::{
    ARCH, Build, Error, OS, Package, Path, PathBuf, Plan, Sdk, SdkMode, Sha256, Store, archive, fs,
    io, parent, sdk::validate_sdk_id, store_key,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use ring::{
    rand::SystemRandom,
    signature::{self, Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, Write},
    os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _, symlink},
    path::Component,
    sync::LazyLock,
    thread,
    time::Duration,
};

const FORMAT_VERSION: u32 = 1;
const KEY_PREFIX: &str = "ed25519-";
const DOMAIN_HEADER: &str = "lithra-native-cache-v1";
const CONFIG_FILE: &str = "cache.json";
const META_DIR: &str = "cache-meta";
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_SIGNATURES: usize = 32;
const MAX_PACKAGE_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_PACKAGE_UNPACKED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_SDK_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_SDK_UNPACKED_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const STREAM_BUF_LEN: usize = 64 * 1024;
const MAX_PUSH_WORKERS: usize = 4;

/// A single configured signed binary cache source and its trusted Ed25519 keys.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CacheSource {
    /// Local directory path or `https://` base URL.
    pub source: String,
    /// Canonical `ed25519-<base64>` public keys trusted for this source.
    pub public_keys: Vec<String>,
}

/// Persistent per-store native binary cache configuration (`<store>/cache.json`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CacheConfig {
    /// Configuration schema version (always `1`).
    pub format: u32,
    /// Optional pinned native SDK BLAKE3 digest (`blake3-...`) for SDK-less prebuilt reuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk_id: Option<String>,
    /// Explicit opt-in to fetch a verified signed SDK on cache miss when building from source.
    #[serde(default)]
    pub auto_fetch_sdk: bool,
    /// Ordered list of trusted signed binary caches.
    #[serde(default)]
    pub caches: Vec<CacheSource>,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            format: FORMAT_VERSION,
            sdk_id: None,
            auto_fetch_sdk: false,
            caches: Vec::new(),
        }
    }
}

/// Effective store cache and native SDK status summary.
#[derive(Clone, Debug, Serialize)]
pub struct CacheStatus {
    /// Canonical path of the local store.
    pub store: PathBuf,
    /// Active SDK mode (`local-sdk`, `prebuilt-sdk-id`, `host-tools`, or `unconfigured`).
    pub mode: String,
    /// Resolved native SDK digest, if any.
    pub sdk_id: Option<String>,
    /// Path of the active local SDK, if present.
    pub sdk_path: Option<PathBuf>,
    /// Whether opt-in automatic verified SDK acquisition is enabled.
    pub auto_fetch_sdk: bool,
    /// Configured and environment-provided signed caches.
    pub caches: Vec<CacheSource>,
}

/// Result summary for `Store::push_cache`.
#[derive(Clone, Debug, Serialize)]
pub struct PushReport {
    /// Packages freshly exported or re-signed into the cache.
    pub pushed: Vec<String>,
    /// Packages already present in the cache with a valid signature from this key.
    pub skipped: Vec<String>,
    /// SDK digest associated with the pushed entries, if any.
    pub sdk_id: Option<String>,
}

/// Result summary for `Store::pull_cache`.
#[derive(Clone, Debug, Serialize)]
pub struct PullReport {
    /// Packages pulled and verified from a signed binary cache.
    pub pulled: Vec<String>,
    /// Packages already present and verified in the local store.
    pub reused: Vec<String>,
    /// Pure-Rust toolkit packages assembled locally from verified inputs.
    pub assembled: Vec<String>,
    /// SDK digest used to key the pulled entries, if any.
    pub sdk_id: Option<String>,
}

/// Result summary for `verify_cache_dir`.
#[derive(Clone, Debug, Serialize)]
pub struct VerifyReport {
    /// Number of verified signed package entries.
    pub entries: usize,
    /// Number of verified signed SDK manifests.
    pub sdks: usize,
    /// Number of verified signed default-SDK pointers.
    pub defaults: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
struct SignatureEntry {
    public_key: String,
    signature: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PackageManifest {
    format: u32,
    key: String,
    package: String,
    version: String,
    os: String,
    arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sdk: Option<String>,
    plan_sha256: String,
    output_digest: String,
    archive_blake3: String,
    archive_size: u64,
    signatures: Vec<SignatureEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SdkManifest {
    format: u32,
    os: String,
    arch: String,
    sdk_id: String,
    archive_blake3: String,
    archive_size: u64,
    signatures: Vec<SignatureEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DefaultSdkManifest {
    format: u32,
    os: String,
    arch: String,
    sdk_id: String,
    signatures: Vec<SignatureEntry>,
}

pub(super) struct EffectiveCache {
    pub(super) sdk_id: Option<String>,
    pub(super) auto_fetch_sdk: bool,
    pub(super) caches: Vec<CacheSource>,
}

impl PackageManifest {
    fn signing_message(&self) -> io::Result<Vec<u8>> {
        let sdk = self.sdk.as_deref().unwrap_or("none");
        for field in [
            self.key.as_str(),
            self.package.as_str(),
            self.version.as_str(),
            self.os.as_str(),
            self.arch.as_str(),
            sdk,
            self.plan_sha256.as_str(),
            self.output_digest.as_str(),
            self.archive_blake3.as_str(),
        ] {
            reject_control_chars(field)?;
        }
        Ok(format!(
            "{DOMAIN_HEADER}\npackage\nkey={}\npackage={}\nversion={}\nos={}\narch={}\nsdk={sdk}\nplan_sha256={}\noutput_digest={}\narchive_blake3={}\narchive_size={}\n",
            self.key,
            self.package,
            self.version,
            self.os,
            self.arch,
            self.plan_sha256,
            self.output_digest,
            self.archive_blake3,
            self.archive_size,
        )
        .into_bytes())
    }

    fn matches_payload(&self, other: &Self) -> bool {
        self.format == other.format
            && self.key == other.key
            && self.package == other.package
            && self.version == other.version
            && self.os == other.os
            && self.arch == other.arch
            && self.sdk == other.sdk
            && self.plan_sha256 == other.plan_sha256
            && self.output_digest == other.output_digest
            && self.archive_blake3 == other.archive_blake3
            && self.archive_size == other.archive_size
    }
}

impl SdkManifest {
    fn signing_message(&self) -> io::Result<Vec<u8>> {
        for field in [
            self.os.as_str(),
            self.arch.as_str(),
            self.sdk_id.as_str(),
            self.archive_blake3.as_str(),
        ] {
            reject_control_chars(field)?;
        }
        Ok(format!(
            "{DOMAIN_HEADER}\nsdk\nos={}\narch={}\nsdk_id={}\narchive_blake3={}\narchive_size={}\n",
            self.os, self.arch, self.sdk_id, self.archive_blake3, self.archive_size,
        )
        .into_bytes())
    }

    fn matches_payload(&self, other: &Self) -> bool {
        self.format == other.format
            && self.os == other.os
            && self.arch == other.arch
            && self.sdk_id == other.sdk_id
            && self.archive_blake3 == other.archive_blake3
            && self.archive_size == other.archive_size
    }
}

impl DefaultSdkManifest {
    fn signing_message(&self) -> io::Result<Vec<u8>> {
        for field in [self.os.as_str(), self.arch.as_str(), self.sdk_id.as_str()] {
            reject_control_chars(field)?;
        }
        Ok(format!(
            "{DOMAIN_HEADER}\nsdk-default\nos={}\narch={}\nsdk_id={}\n",
            self.os, self.arch, self.sdk_id,
        )
        .into_bytes())
    }
}

fn reject_control_chars(value: &str) -> io::Result<()> {
    if value.is_empty() || value.bytes().any(|b| b == b'\n' || b == b'\r' || b == 0) {
        return Err(Error::other("invalid control character in cache metadata"));
    }
    Ok(())
}

fn validate_safe_token(token: &str, label: &str) -> io::Result<()> {
    if token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::other(format!("invalid {label}: {token:?}")));
    }
    Ok(())
}

fn validate_blake3_hex(hex: &str) -> io::Result<()> {
    if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(Error::other(format!(
            "invalid archive BLAKE3 hash: {hex:?}"
        )));
    }
    Ok(())
}

/// Generate a new Ed25519 signing key pair in fresh files.
///
/// The private key is written in PKCS#8 DER format with mode `0600`.
/// The public key is written as `ed25519-<base64>` and returned as a string.
///
/// # Errors
/// Fails if either file already exists or key generation fails.
pub fn keygen(secret: &Path, public: &Path) -> io::Result<String> {
    let der = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| Error::other("Ed25519 key generation failed"))?;
    let pair = Ed25519KeyPair::from_pkcs8(der.as_ref())
        .map_err(|_| Error::other("invalid generated Ed25519 key"))?;
    let encoded = format!(
        "{KEY_PREFIX}{}",
        STANDARD.encode(pair.public_key().as_ref())
    );
    let mut private = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(secret)?;
    private.write_all(der.as_ref())?;
    File::create_new(public)?.write_all(format!("{encoded}\n").as_bytes())?;
    Ok(encoded)
}

/// Parse an inline `ed25519-<base64>` key, a text public-key file, or a raw 32-byte `.pub` file.
///
/// # Errors
/// Fails if the key cannot be read or is not a valid 32-byte Ed25519 public key.
pub fn parse_public_key(spec: &str) -> io::Result<String> {
    let trimmed = spec.trim();
    if trimmed.starts_with(KEY_PREFIX) {
        let bytes = decode_public_key(trimmed)?;
        return Ok(format!("{KEY_PREFIX}{}", STANDARD.encode(bytes)));
    }
    let raw = fs::read(Path::new(trimmed))
        .map_err(|e| Error::other(format!("read public key {trimmed}: {e}")))?;
    if raw.len() == 32 {
        return Ok(format!("{KEY_PREFIX}{}", STANDARD.encode(&raw)));
    }
    let text = std::str::from_utf8(&raw)
        .map_err(|_| Error::other(format!("invalid Ed25519 public key in {trimmed}")))?
        .trim();
    let bytes = decode_public_key(text)?;
    Ok(format!("{KEY_PREFIX}{}", STANDARD.encode(bytes)))
}

fn decode_public_key(formatted: &str) -> io::Result<[u8; 32]> {
    let payload = formatted
        .strip_prefix(KEY_PREFIX)
        .ok_or_else(|| Error::other(format!("expected {KEY_PREFIX}<base64> public key")))?;
    let bytes = STANDARD
        .decode(payload)
        .map_err(|e| Error::other(format!("invalid public key base64: {e}")))?;
    bytes
        .try_into()
        .map_err(|_| Error::other("Ed25519 public key must be exactly 32 bytes"))
}

fn load_signer(secret: &Path) -> io::Result<(Ed25519KeyPair, String)> {
    let data = fs::read(secret)
        .map_err(|e| Error::other(format!("read secret key {}: {e}", secret.display())))?;
    let pair = Ed25519KeyPair::from_pkcs8(&data)
        .map_err(|_| Error::other("invalid Ed25519 PKCS#8 secret key"))?;
    let public = format!(
        "{KEY_PREFIX}{}",
        STANDARD.encode(pair.public_key().as_ref())
    );
    Ok((pair, public))
}

fn sign_message(pair: &Ed25519KeyPair, public_key: &str, message: &[u8]) -> SignatureEntry {
    let sig = pair.sign(message);
    SignatureEntry {
        public_key: public_key.to_owned(),
        signature: STANDARD.encode(sig.as_ref()),
    }
}

fn verify_signatures(
    message: &[u8],
    signatures: &[SignatureEntry],
    trusted_keys: &[String],
) -> io::Result<()> {
    if trusted_keys.is_empty() {
        return Err(Error::other("no trusted cache public keys configured"));
    }
    if signatures.is_empty() || signatures.len() > MAX_SIGNATURES {
        return Err(Error::other("missing or excessive cache signatures"));
    }
    let decoded_trusted: Vec<(&str, [u8; 32])> = trusted_keys
        .iter()
        .map(|k| Ok((k.as_str(), decode_public_key(k)?)))
        .collect::<io::Result<_>>()?;
    for entry in signatures {
        let Ok(sig_bytes) = STANDARD.decode(&entry.signature) else {
            continue;
        };
        if sig_bytes.len() != 64 {
            continue;
        }
        // Check the hinted trusted key first, then fall back to every trusted key
        // so key verification never relies on an untrusted key label.
        for (label, key_bytes) in &decoded_trusted {
            if *label == entry.public_key
                && signature::UnparsedPublicKey::new(&signature::ED25519, key_bytes)
                    .verify(message, &sig_bytes)
                    .is_ok()
            {
                return Ok(());
            }
        }
        for (label, key_bytes) in &decoded_trusted {
            if *label != entry.public_key
                && signature::UnparsedPublicKey::new(&signature::ED25519, key_bytes)
                    .verify(message, &sig_bytes)
                    .is_ok()
            {
                return Ok(());
            }
        }
    }
    Err(Error::other(
        "untrusted binary cache signature or modified cache metadata",
    ))
}

fn normalize_source(source: &str) -> io::Result<String> {
    let trimmed = source.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return Err(Error::other("invalid cache source"));
    }
    if trimmed.starts_with("http://") {
        return Err(Error::other(
            "remote binary caches require https:// (plaintext http:// is refused)",
        ));
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let host = rest.split('/').next().unwrap_or("");
        if host.is_empty() || host.contains('@') {
            return Err(Error::other(
                "expected an https:// cache URL without embedded credentials",
            ));
        }
        return Ok(trimmed.trim_end_matches('/').to_owned());
    }
    if trimmed.contains("://") {
        return Err(Error::other(format!(
            "unsupported cache URL scheme in {trimmed:?}; use a local directory or https://"
        )));
    }
    let path = Path::new(trimmed);
    let resolved = if path.exists() {
        path.canonicalize()?
    } else if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()?.join(path)
    };
    resolved
        .to_str()
        .map(|s| s.trim_end_matches('/').to_owned())
        .ok_or_else(|| Error::other("cache directory path must be valid UTF-8"))
}

fn parse_key_list(specs: &[String]) -> io::Result<Vec<String>> {
    if specs.is_empty() {
        return Err(Error::other(
            "at least one trusted --public key is required",
        ));
    }
    let mut unique = BTreeSet::new();
    let mut keys = Vec::with_capacity(specs.len());
    for spec in specs {
        let key = parse_public_key(spec)?;
        if unique.insert(key.clone()) {
            keys.push(key);
        }
    }
    Ok(keys)
}

impl CacheConfig {
    fn validate(&self) -> io::Result<()> {
        if self.format != FORMAT_VERSION {
            return Err(Error::other(format!(
                "unsupported cache config format {}",
                self.format
            )));
        }
        if let Some(id) = &self.sdk_id {
            validate_sdk_id(id)?;
        }
        for entry in &self.caches {
            let _ = normalize_source(&entry.source)?;
            if entry.public_keys.is_empty() {
                return Err(Error::other(format!(
                    "cache {} has no trusted public keys",
                    entry.source
                )));
            }
            for key in &entry.public_keys {
                let _ = decode_public_key(key)?;
            }
        }
        Ok(())
    }
}

fn read_config(store_root: &Path) -> io::Result<CacheConfig> {
    let path = store_root.join(CONFIG_FILE);
    match fs::read(&path) {
        Ok(bytes) => {
            let cfg: CacheConfig = serde_json::from_slice(&bytes)
                .map_err(|e| Error::other(format!("invalid {}: {e}", path.display())))?;
            cfg.validate()?;
            Ok(cfg)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(CacheConfig::default()),
        Err(e) => Err(e),
    }
}

fn write_config(store_root: &Path, cfg: &CacheConfig) -> io::Result<()> {
    cfg.validate()?;
    let bytes = serde_json::to_vec_pretty(cfg)?;
    let mut tmp = tempfile::NamedTempFile::new_in(store_root)?;
    tmp.write_all(&bytes)?;
    tmp.write_all(b"\n")?;
    tmp.persist(store_root.join(CONFIG_FILE))
        .map_err(|e| e.error)?;
    Ok(())
}

pub(super) fn load_effective_cache(store_root: &Path) -> io::Result<EffectiveCache> {
    let cfg = read_config(store_root)?;
    let mut caches = Vec::new();
    if let Some(env_source) = env::var_os("LITHRA_CACHE") {
        let source_str = env_source
            .to_str()
            .ok_or_else(|| Error::other("LITHRA_CACHE must be valid UTF-8"))?;
        let key_os = env::var_os("LITHRA_CACHE_PUBLIC_KEY").ok_or_else(|| {
            Error::other("LITHRA_CACHE requires LITHRA_CACHE_PUBLIC_KEY for signature verification")
        })?;
        let key_str = key_os
            .to_str()
            .ok_or_else(|| Error::other("LITHRA_CACHE_PUBLIC_KEY must be valid UTF-8"))?;
        let source = normalize_source(source_str)?;
        let key = parse_public_key(key_str)?;
        caches.push(CacheSource {
            source,
            public_keys: vec![key],
        });
    }
    caches.extend(cfg.caches);

    let env_sdk_id = match env::var_os("LITHRA_SDK_ID") {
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
    let auto_fetch_sdk = cfg.auto_fetch_sdk
        || env::var_os("LITHRA_AUTO_FETCH_SDK").is_some_and(|v| v == "1" || v == "true");

    Ok(EffectiveCache {
        sdk_id: env_sdk_id.or(cfg.sdk_id),
        auto_fetch_sdk,
        caches,
    })
}

fn cache_http_client() -> &'static ureq::Agent {
    static CLIENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
        #[expect(
            clippy::duration_suboptimal_units,
            reason = "Keep compatibility with the Rust 1.90 bootstrap compiler"
        )]
        const TIMEOUT: Duration = Duration::from_secs(180);
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_global(Some(TIMEOUT))
            .build();
        ureq::Agent::new_with_config(config)
    });
    &CLIENT
}

fn http_get_optional(url: &str) -> io::Result<Option<ureq::http::Response<ureq::Body>>> {
    let client = cache_http_client();
    let mut retries = [1u64, 2].into_iter();
    loop {
        match client.get(url).call() {
            Ok(resp) => return Ok(Some(resp)),
            Err(ureq::Error::StatusCode(404)) => return Ok(None),
            Err(err) => {
                if !matches!(err, ureq::Error::StatusCode(400..=499))
                    && let Some(delay) = retries.next()
                {
                    thread::sleep(Duration::from_secs(delay));
                    continue;
                }
                return Err(Error::other(format!("fetch {url}: {err}")));
            }
        }
    }
}

fn fetch_optional_bytes(
    source: &str,
    rel_path: &str,
    max_bytes: u64,
    offline: bool,
) -> io::Result<Option<Vec<u8>>> {
    if source.starts_with("https://") {
        if offline {
            return Err(Error::other(format!(
                "offline: cannot access remote binary cache {source}"
            )));
        }
        let url = format!("{source}/{rel_path}");
        let Some(mut resp) = http_get_optional(&url)? else {
            return Ok(None);
        };
        let mut reader = resp
            .body_mut()
            .as_reader()
            .take(max_bytes.saturating_add(1));
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf)?;
        if u64::try_from(buf.len()).map_err(Error::other)? > max_bytes {
            return Err(Error::other(format!(
                "cache metadata at {url} exceeds {max_bytes} bytes"
            )));
        }
        Ok(Some(buf))
    } else {
        let path = Path::new(source).join(rel_path);
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut buf = Vec::new();
        file.take(max_bytes.saturating_add(1))
            .read_to_end(&mut buf)?;
        if u64::try_from(buf.len()).map_err(Error::other)? > max_bytes {
            return Err(Error::other(format!(
                "cache metadata at {} exceeds {max_bytes} bytes",
                path.display()
            )));
        }
        Ok(Some(buf))
    }
}

struct HashingWriter<W> {
    inner: W,
    hasher: blake3::Hasher,
    bytes: u64,
    limit: Option<u64>,
}

impl<W> HashingWriter<W> {
    fn new(inner: W, limit: Option<u64>) -> Self {
        Self {
            inner,
            hasher: blake3::Hasher::new(),
            bytes: 0,
            limit,
        }
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = u64::try_from(buf.len()).map_err(Error::other)?;
        let next = self
            .bytes
            .checked_add(len)
            .ok_or_else(|| Error::other("archive size overflow"))?;
        if let Some(limit) = self.limit
            && next > limit
        {
            return Err(Error::other(format!(
                "cache archive exceeds declared size of {limit} bytes"
            )));
        }
        self.inner.write_all(buf)?;
        self.hasher.update(buf);
        self.bytes = next;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn fetch_blob_verified(
    source: &str,
    archive_blake3: &str,
    expected_size: u64,
    max_allowed_size: u64,
    stage_dir: &Path,
    offline: bool,
) -> io::Result<tempfile::NamedTempFile> {
    validate_blake3_hex(archive_blake3)?;
    if expected_size > max_allowed_size {
        return Err(Error::other(format!(
            "declared archive size {expected_size} exceeds maximum {max_allowed_size}"
        )));
    }
    let rel = format!("blobs/{archive_blake3}.tar.gz");
    let mut tmp = tempfile::NamedTempFile::new_in(stage_dir)?;
    let (actual_hash, actual_size) = {
        let mut writer = HashingWriter::new(BufWriter::new(tmp.as_file_mut()), Some(expected_size));
        if source.starts_with("https://") {
            if offline {
                return Err(Error::other(format!(
                    "offline: cannot access remote binary cache {source}"
                )));
            }
            let url = format!("{source}/{rel}");
            let Some(mut resp) = http_get_optional(&url)? else {
                return Err(Error::other(format!("missing cache blob {url}")));
            };
            copy_stream(&mut resp.body_mut().as_reader(), &mut writer)?;
        } else {
            let path = Path::new(source).join(&rel);
            let mut file = File::open(&path)
                .map_err(|e| Error::other(format!("missing cache blob {}: {e}", path.display())))?;
            copy_stream(&mut file, &mut writer)?;
        }
        writer.flush()?;
        (writer.hasher.finalize().to_hex().to_string(), writer.bytes)
    };
    if actual_size != expected_size {
        return Err(Error::other(format!(
            "cache archive size mismatch: expected {expected_size} bytes, got {actual_size}"
        )));
    }
    if actual_hash != archive_blake3 {
        return Err(Error::other(format!(
            "cache archive BLAKE3 mismatch: expected {archive_blake3}, got {actual_hash}"
        )));
    }
    tmp.as_file_mut().seek(io::SeekFrom::Start(0))?;
    Ok(tmp)
}

fn copy_stream(reader: &mut impl Read, writer: &mut impl Write) -> io::Result<()> {
    let mut buf = vec![0u8; STREAM_BUF_LEN];
    loop {
        let read = reader.read(&mut buf)?;
        if read == 0 {
            break;
        }
        let chunk = buf
            .get(..read)
            .ok_or_else(|| Error::other("invalid read slice"))?;
        writer.write_all(chunk)?;
    }
    Ok(())
}

fn append_exact_tree<W: Write>(
    tar: &mut tar::Builder<W>,
    root: &Path,
    canonical_root: Option<&Path>,
    dir: &Path,
) -> io::Result<()> {
    let mut items = fs::read_dir(root.join(dir))?.collect::<io::Result<Vec<_>>>()?;
    items.sort_by_key(fs::DirEntry::file_name);
    for entry in items {
        let rel = dir.join(entry.file_name());
        let full = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let target = fs::read_link(&full)?;
            if let Some(canon) = canonical_root
                && (target.is_absolute() || !full.canonicalize()?.starts_with(canon))
            {
                return Err(Error::other(format!(
                    "external symlink cannot be cached: {}",
                    rel.display()
                )));
            }
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_mode(0o777);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header.set_size(0);
            tar.append_link(&mut header, &rel, &target)?;
        } else if kind.is_dir() {
            let mode = entry.metadata()?.permissions().mode() & 0o7777;
            if mode & 0o6000 != 0 {
                return Err(Error::other(format!(
                    "refusing to cache setuid/setgid directory {}",
                    rel.display()
                )));
            }
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_mode(mode);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header.set_size(0);
            header.set_cksum();
            tar.append_data(&mut header, &rel, io::empty())?;
            append_exact_tree(tar, root, canonical_root, &rel)?;
        } else if kind.is_file() {
            let mut file = File::open(&full)?;
            let meta = file.metadata()?;
            let mode = meta.permissions().mode() & 0o7777;
            if mode & 0o6000 != 0 {
                return Err(Error::other(format!(
                    "refusing to cache setuid/setgid file {}",
                    rel.display()
                )));
            }
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_mode(mode);
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header.set_size(meta.len());
            header.set_cksum();
            tar.append_data(&mut header, &rel, &mut file)?;
        } else {
            return Err(Error::other(format!(
                "unexpected special file in tree: {}",
                rel.display()
            )));
        }
    }
    Ok(())
}

fn pack_tree_to_blob(
    root: &Path,
    blobs_dir: &Path,
    allow_guest_symlinks: bool,
) -> io::Result<(String, u64)> {
    fs::create_dir_all(blobs_dir)?;
    let canon = if allow_guest_symlinks {
        None
    } else {
        Some(root.canonicalize()?)
    };
    let mut tmp = tempfile::NamedTempFile::new_in(blobs_dir)?;
    let (hash_hex, size) = {
        let hashing = HashingWriter::new(BufWriter::new(tmp.as_file_mut()), None);
        let gz = GzEncoder::new(hashing, Compression::fast());
        let mut tar = tar::Builder::new(gz);
        tar.follow_symlinks(false);
        append_exact_tree(&mut tar, root, canon.as_deref(), Path::new(""))?;
        let gz = tar.into_inner()?;
        let mut hashing = gz.finish()?;
        hashing.flush()?;
        (
            hashing.hasher.finalize().to_hex().to_string(),
            hashing.bytes,
        )
    };
    let dest = blobs_dir.join(format!("{hash_hex}.tar.gz"));
    if !dest.try_exists()? {
        match tmp.persist_noclobber(&dest) {
            Ok(_) => {}
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.error),
        }
    }
    Ok((hash_hex, size))
}

fn clean_relative_path(raw: &Path) -> io::Result<PathBuf> {
    let mut clean = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::Prefix(_)
            | Component::RootDir
            | Component::ParentDir
            | Component::CurDir => {
                return Err(Error::other(format!(
                    "unsafe archive path: {}",
                    raw.display()
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(Error::other("empty archive path"));
    }
    Ok(clean)
}

fn ensure_safe_parents(root: &Path, rel: &Path) -> io::Result<()> {
    let mut cur = root.to_path_buf();
    if let Some(parent_rel) = rel.parent() {
        for part in parent_rel.components() {
            let Component::Normal(name) = part else {
                return Err(Error::other("invalid parent component"));
            };
            cur.push(name);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                        return Err(Error::other(format!(
                            "archive path traverses non-directory: {}",
                            rel.display()
                        )));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&cur)?;
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

fn unpack_regular_file(
    entry: &mut tar::Entry<'_, GzDecoder<BufReader<File>>>,
    target: &Path,
    mode: u32,
    unpacked_bytes: &mut u64,
    max_unpacked_bytes: u64,
    copy_buf: &mut [u8],
) -> io::Result<()> {
    let declared_size = entry.size();
    *unpacked_bytes = unpacked_bytes
        .checked_add(declared_size)
        .filter(|total| *total <= max_unpacked_bytes)
        .ok_or_else(|| {
            Error::other(format!(
                "unpacked cache archive exceeds {max_unpacked_bytes} bytes"
            ))
        })?;
    let mut out = File::create_new(target)?;
    let mut written = 0u64;
    loop {
        let read = entry.read(copy_buf)?;
        if read == 0 {
            break;
        }
        let chunk = copy_buf
            .get(..read)
            .ok_or_else(|| Error::other("invalid read chunk"))?;
        out.write_all(chunk)?;
        written = written
            .checked_add(u64::try_from(read).map_err(Error::other)?)
            .ok_or_else(|| Error::other("file size overflow"))?;
        if written > declared_size {
            return Err(Error::other("archive entry exceeded header size"));
        }
    }
    if written != declared_size {
        return Err(Error::other("truncated file inside cache archive"));
    }
    drop(out);
    fs::set_permissions(target, fs::Permissions::from_mode(mode))
}

fn unpack_tar_gz_checked(
    archive_file: File,
    dest: &Path,
    allow_guest_symlinks: bool,
    max_unpacked_bytes: u64,
) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    let mut archive = tar::Archive::new(GzDecoder::new(BufReader::new(archive_file)));
    let mut seen = BTreeSet::new();
    let mut dir_modes: Vec<(PathBuf, u32)> = Vec::new();
    let mut unpacked_bytes = 0u64;
    let mut copy_buf = vec![0u8; STREAM_BUF_LEN];

    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw_path = entry.path()?.into_owned();
        let rel = clean_relative_path(&raw_path)?;
        if !seen.insert(rel.clone()) {
            return Err(Error::other(format!(
                "duplicate entry in cache archive: {}",
                rel.display()
            )));
        }
        let mode = entry.header().mode()? & 0o7777;
        if mode & 0o6000 != 0 {
            return Err(Error::other(format!(
                "refusing setuid/setgid archive entry: {}",
                rel.display()
            )));
        }
        ensure_safe_parents(dest, &rel)?;
        let target = dest.join(&rel);

        match entry.header().entry_type() {
            tar::EntryType::Directory => {
                match fs::symlink_metadata(&target) {
                    Ok(meta) if meta.file_type().is_dir() => {}
                    Ok(_) => {
                        return Err(Error::other(format!(
                            "archive directory collides with existing file: {}",
                            rel.display()
                        )));
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir(&target)?,
                    Err(e) => return Err(e),
                }
                // Keep directory writable while unpacking children; apply exact mode bottom-up.
                fs::set_permissions(&target, fs::Permissions::from_mode(mode | 0o700))?;
                dir_modes.push((target, mode));
            }
            tar::EntryType::Regular => {
                unpack_regular_file(
                    &mut entry,
                    &target,
                    mode,
                    &mut unpacked_bytes,
                    max_unpacked_bytes,
                    &mut copy_buf,
                )?;
            }
            tar::EntryType::Symlink => {
                let link_target = entry
                    .link_name()?
                    .ok_or_else(|| Error::other("missing symlink target in cache archive"))?
                    .into_owned();
                if !allow_guest_symlinks && link_target.is_absolute() {
                    return Err(Error::other(format!(
                        "absolute symlink refused in package archive: {}",
                        rel.display()
                    )));
                }
                symlink(&link_target, &target)?;
            }
            other => {
                return Err(Error::other(format!(
                    "unsupported entry type {other:?} in cache archive: {}",
                    rel.display()
                )));
            }
        }
    }

    // Apply exact directory permissions deepest-first so read-only directories succeed.
    dir_modes.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (dir_path, mode) in dir_modes {
        fs::set_permissions(dir_path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn write_json_atomic<T: Serialize>(dir: &Path, filename: &str, value: &T) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec_pretty(value)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.write_all(b"\n")?;
    tmp.persist(dir.join(filename)).map_err(|e| e.error)?;
    Ok(())
}

fn default_sdk_filename() -> String {
    format!("default-{OS}-{ARCH}.json")
}

fn plan_sha256_sri(plan_json: &[u8]) -> String {
    format!("sha256-{}", STANDARD.encode(Sha256::digest(plan_json)))
}

fn verify_blob_file(path: &Path, expected_hash: &str, expected_size: u64) -> io::Result<()> {
    validate_blake3_hex(expected_hash)?;
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != expected_size {
        return Err(Error::other(format!(
            "blob size mismatch at {}: expected {expected_size}, got {}",
            path.display(),
            meta.len()
        )));
    }
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; STREAM_BUF_LEN];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        let chunk = buf
            .get(..read)
            .ok_or_else(|| Error::other("invalid read slice"))?;
        hasher.update(chunk);
    }
    let actual = hasher.finalize().to_hex().to_string();
    if actual != expected_hash {
        return Err(Error::other(format!(
            "blob BLAKE3 mismatch at {}: expected {expected_hash}, got {actual}",
            path.display()
        )));
    }
    Ok(())
}

fn resolve_default_sdk_from_source(
    source: &CacheSource,
    store_root: Option<&Path>,
    offline: bool,
) -> io::Result<Option<String>> {
    let rel = format!("sdks/{}", default_sdk_filename());
    let fetched = match fetch_optional_bytes(&source.source, &rel, MAX_MANIFEST_BYTES, offline) {
        Ok(Some(bytes)) => Some((bytes, true)),
        Ok(None) => None,
        Err(err) if offline && source.source.starts_with("https://") => {
            if let Some(root) = store_root {
                let cached = root.join(META_DIR).join(default_sdk_filename());
                match fs::read(&cached) {
                    Ok(bytes) => Some((bytes, false)),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(err),
                    Err(e) => return Err(e),
                }
            } else {
                return Err(err);
            }
        }
        Err(err) => return Err(err),
    };
    let Some((bytes, should_cache)) = fetched else {
        return Ok(None);
    };
    let manifest: DefaultSdkManifest = serde_json::from_slice(&bytes)
        .map_err(|e| Error::other(format!("invalid default SDK manifest: {e}")))?;
    if manifest.format != FORMAT_VERSION || manifest.os != OS || manifest.arch != ARCH {
        return Err(Error::other(
            "incompatible default SDK manifest format or platform",
        ));
    }
    validate_sdk_id(&manifest.sdk_id)?;
    verify_signatures(
        &manifest.signing_message()?,
        &manifest.signatures,
        &source.public_keys,
    )?;
    if should_cache && let Some(root) = store_root {
        let meta_dir = root.join(META_DIR);
        let _ = write_json_atomic(&meta_dir, &default_sdk_filename(), &manifest);
    }
    Ok(Some(manifest.sdk_id))
}

pub(super) fn resolve_default_sdk_id(
    caches: &[CacheSource],
    store_root: &Path,
    offline: bool,
) -> io::Result<Option<String>> {
    let mut last_err = None;
    for source in caches {
        match resolve_default_sdk_from_source(source, Some(store_root), offline) {
            Ok(Some(id)) => return Ok(Some(id)),
            Ok(None) => {}
            Err(err) => last_err = Some(err),
        }
    }
    if let Some(err) = last_err {
        return Err(err);
    }
    Ok(None)
}

pub(super) struct PullRequest<'a> {
    pub(super) key: &'a str,
    pub(super) pkg: &'a Package,
    pub(super) sdk_id: Option<&'a str>,
    pub(super) plan_json: &'a [u8],
}

pub(super) fn try_pull_package(
    store_root: &Path,
    offline: bool,
    caches: &[CacheSource],
    req: &PullRequest<'_>,
) -> io::Result<Option<(PathBuf, String)>> {
    validate_safe_token(req.key, "store key")?;
    let rel = format!("entries/{}.json", req.key);
    let expected_plan_sha = plan_sha256_sri(req.plan_json);

    for cache in caches {
        let Some(bytes) = fetch_optional_bytes(&cache.source, &rel, MAX_MANIFEST_BYTES, offline)?
        else {
            continue;
        };
        let manifest: PackageManifest = serde_json::from_slice(&bytes)
            .map_err(|e| Error::other(format!("invalid cache manifest for {}: {e}", req.key)))?;
        if manifest.format != FORMAT_VERSION {
            return Err(Error::other(format!(
                "unsupported cache manifest format {}",
                manifest.format
            )));
        }
        verify_signatures(
            &manifest.signing_message()?,
            &manifest.signatures,
            &cache.public_keys,
        )?;
        if manifest.key != req.key
            || manifest.package != req.pkg.name
            || manifest.version != req.pkg.version
            || manifest.os != OS
            || manifest.arch != ARCH
            || manifest.sdk.as_deref() != req.sdk_id
            || manifest.plan_sha256 != expected_plan_sha
        {
            return Err(Error::other(format!(
                "signed cache manifest mismatch for {}",
                req.pkg.name
            )));
        }
        if !manifest.output_digest.starts_with("blake3-") || manifest.output_digest.len() != 50 {
            return Err(Error::other("invalid output digest in cache manifest"));
        }

        let work = tempfile::tempdir_in(store_root)?;
        let blob = fetch_blob_verified(
            &cache.source,
            &manifest.archive_blake3,
            manifest.archive_size,
            MAX_PACKAGE_ARCHIVE_BYTES,
            work.path(),
            offline,
        )?;
        let stage = work.path().join("entry");
        let dest = stage.join("out");
        let archive_file = File::open(blob.path())?;
        unpack_tar_gz_checked(archive_file, &dest, false, MAX_PACKAGE_UNPACKED_BYTES)?;
        drop(blob);

        let actual_digest = archive::checksum(&dest)?;
        if actual_digest != manifest.output_digest {
            return Err(Error::other(format!(
                "output tree digest mismatch after unpacking {}",
                req.pkg.name
            )));
        }
        let unpacked_plan = fs::read(dest.join("share/lithra/plan.json")).map_err(|e| {
            Error::other(format!(
                "missing share/lithra/plan.json in cached {}: {e}",
                req.pkg.name
            ))
        })?;
        if unpacked_plan != req.plan_json {
            return Err(Error::other(format!(
                "plan.json mismatch inside cached {}",
                req.pkg.name
            )));
        }
        fs::write(stage.join("digest"), &actual_digest)?;
        let entry = store_root.join("store").join(req.key);
        let out = entry.join("out");
        fs::rename(&stage, &entry)?;
        return Ok(Some((out, actual_digest)));
    }
    Ok(None)
}

pub(super) fn pull_sdk_from_caches(
    store_root: &Path,
    offline: bool,
    caches: &[CacheSource],
    expected_sdk_id: Option<&str>,
    destination: &Path,
) -> io::Result<String> {
    if destination.is_symlink() || destination.try_exists()? {
        return Err(Error::other(format!(
            "destination already exists: {}",
            destination.display()
        )));
    }
    let sdk_id = match expected_sdk_id {
        Some(id) => {
            validate_sdk_id(id)?;
            id.to_owned()
        }
        None => resolve_default_sdk_id(caches, store_root, offline)?
            .ok_or_else(|| Error::other("no signed default SDK found in configured caches"))?,
    };
    validate_safe_token(&sdk_id, "SDK digest")?;
    let rel = format!("sdks/{sdk_id}.json");

    for cache in caches {
        let Some(bytes) = fetch_optional_bytes(&cache.source, &rel, MAX_MANIFEST_BYTES, offline)?
        else {
            continue;
        };
        let manifest: SdkManifest = serde_json::from_slice(&bytes)
            .map_err(|e| Error::other(format!("invalid SDK cache manifest: {e}")))?;
        if manifest.format != FORMAT_VERSION {
            return Err(Error::other(format!(
                "unsupported SDK manifest format {}",
                manifest.format
            )));
        }
        verify_signatures(
            &manifest.signing_message()?,
            &manifest.signatures,
            &cache.public_keys,
        )?;
        if manifest.os != OS || manifest.arch != ARCH || manifest.sdk_id != sdk_id {
            return Err(Error::other(
                "signed SDK manifest does not match requested SDK or platform",
            ));
        }

        let dest_parent = parent(destination);
        fs::create_dir_all(dest_parent)?;
        let work = tempfile::tempdir_in(dest_parent)?;
        let blob = fetch_blob_verified(
            &cache.source,
            &manifest.archive_blake3,
            manifest.archive_size,
            MAX_SDK_ARCHIVE_BYTES,
            work.path(),
            offline,
        )?;
        let stage = work.path().join("sdk");
        let root = stage.join("root");
        let archive_file = File::open(blob.path())?;
        unpack_tar_gz_checked(archive_file, &root, true, MAX_SDK_UNPACKED_BYTES)?;
        drop(blob);

        let actual_id = Store::sdk_id(&root)?;
        if actual_id != sdk_id {
            return Err(Error::other(format!(
                "unpacked SDK digest mismatch: expected {sdk_id}, got {actual_id}"
            )));
        }
        fs::write(stage.join("digest"), format!("{actual_id}\n"))?;
        #[cfg(target_os = "linux")]
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            &stage,
            rustix::fs::CWD,
            destination,
            rustix::fs::RenameFlags::NOREPLACE,
        )?;
        #[cfg(not(target_os = "linux"))]
        {
            if destination.is_symlink() || destination.try_exists()? {
                return Err(Error::other(format!(
                    "destination already exists: {}",
                    destination.display()
                )));
            }
            fs::rename(&stage, destination)?;
        }
        return Ok(actual_id);
    }
    Err(Error::other(format!(
        "signed SDK {sdk_id} not found in configured binary caches"
    )))
}

/// Verify every signed manifest and referenced blob in a local binary cache directory offline.
///
/// # Errors
/// Rejects malformed manifests, untrusted signatures, missing blobs, or hash mismatches.
pub fn verify_cache_dir(dir: &Path, public_keys: &[String]) -> io::Result<VerifyReport> {
    let trusted = parse_key_list(public_keys)?;
    let mut report = VerifyReport {
        entries: 0,
        sdks: 0,
        defaults: 0,
    };
    let blobs_dir = dir.join("blobs");

    let entries_dir = dir.join("entries");
    if entries_dir.try_exists()? {
        for item in fs::read_dir(&entries_dir)? {
            let item = item?;
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(|| Error::other("non-UTF-8 entry filename"))?;
            let manifest: PackageManifest = serde_json::from_slice(&fs::read(&path)?)
                .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
            if manifest.format != FORMAT_VERSION || manifest.key != stem {
                return Err(Error::other(format!(
                    "manifest key mismatch in {}",
                    path.display()
                )));
            }
            verify_signatures(&manifest.signing_message()?, &manifest.signatures, &trusted)?;
            let blob = blobs_dir.join(format!("{}.tar.gz", manifest.archive_blake3));
            verify_blob_file(&blob, &manifest.archive_blake3, manifest.archive_size)?;
            report.entries = report.entries.saturating_add(1);
        }
    }

    let sdks_dir = dir.join("sdks");
    if sdks_dir.try_exists()? {
        for item in fs::read_dir(&sdks_dir)? {
            let item = item?;
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let name = item.file_name();
            let name_str = name
                .to_str()
                .ok_or_else(|| Error::other("non-UTF-8 SDK manifest filename"))?;
            let bytes = fs::read(&path)?;
            if name_str.starts_with("default-") {
                let manifest: DefaultSdkManifest = serde_json::from_slice(&bytes)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                if manifest.format != FORMAT_VERSION {
                    return Err(Error::other(format!(
                        "unsupported format in {}",
                        path.display()
                    )));
                }
                validate_sdk_id(&manifest.sdk_id)?;
                verify_signatures(&manifest.signing_message()?, &manifest.signatures, &trusted)?;
                report.defaults = report.defaults.saturating_add(1);
            } else {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| Error::other("non-UTF-8 SDK filename"))?;
                let manifest: SdkManifest = serde_json::from_slice(&bytes)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                if manifest.format != FORMAT_VERSION || manifest.sdk_id != stem {
                    return Err(Error::other(format!(
                        "SDK manifest id mismatch in {}",
                        path.display()
                    )));
                }
                validate_sdk_id(&manifest.sdk_id)?;
                verify_signatures(&manifest.signing_message()?, &manifest.signatures, &trusted)?;
                let blob = blobs_dir.join(format!("{}.tar.gz", manifest.archive_blake3));
                verify_blob_file(&blob, &manifest.archive_blake3, manifest.archive_size)?;
                report.sdks = report.sdks.saturating_add(1);
            }
        }
    }

    Ok(report)
}

fn write_default_sdk_manifest(
    dir: &Path,
    sdk_id: &str,
    pair: &Ed25519KeyPair,
    public_key: &str,
) -> io::Result<()> {
    validate_sdk_id(sdk_id)?;
    let sdks_dir = dir.join("sdks");
    let filename = default_sdk_filename();
    let mut manifest = DefaultSdkManifest {
        format: FORMAT_VERSION,
        os: OS.into(),
        arch: ARCH.into(),
        sdk_id: sdk_id.to_owned(),
        signatures: Vec::new(),
    };
    let msg = manifest.signing_message()?;
    let sig = sign_message(pair, public_key, &msg);
    let path = sdks_dir.join(&filename);
    if path.try_exists()? {
        let existing: DefaultSdkManifest = serde_json::from_slice(&fs::read(&path)?)?;
        if existing.os == manifest.os
            && existing.arch == manifest.arch
            && existing.sdk_id == manifest.sdk_id
        {
            manifest.signatures = existing.signatures;
            manifest
                .signatures
                .retain(|s| s.public_key != sig.public_key);
        }
    }
    manifest.signatures.push(sig);
    write_json_atomic(&sdks_dir, &filename, &manifest)
}

impl Store {
    /// Read the persistent binary cache configuration for this store.
    ///
    /// # Errors
    /// Fails if `<store>/cache.json` is malformed or contains invalid keys or sources.
    pub fn cache_config(&self) -> io::Result<CacheConfig> {
        read_config(&self.root)
    }

    /// Add or update a trusted signed binary cache in `<store>/cache.json`.
    ///
    /// If `sdk_id` is `None` and the store has no pinned `sdk_id` yet, attempts to
    /// read and verify a signed default SDK pointer from the newly added cache.
    ///
    /// # Errors
    /// Rejects invalid sources, invalid public keys, or invalid SDK digests.
    pub fn add_cache(
        &self,
        source: &str,
        public_keys: &[String],
        sdk_id: Option<&str>,
        auto_fetch_sdk: Option<bool>,
    ) -> io::Result<CacheConfig> {
        let normalized = normalize_source(source)?;
        let keys = parse_key_list(public_keys)?;
        if let Some(id) = sdk_id {
            validate_sdk_id(id)?;
        }
        let mut cfg = read_config(&self.root)?;
        if let Some(existing) = cfg.caches.iter_mut().find(|c| c.source == normalized) {
            for key in &keys {
                if !existing.public_keys.contains(key) {
                    existing.public_keys.push(key.clone());
                }
            }
        } else {
            cfg.caches.push(CacheSource {
                source: normalized.clone(),
                public_keys: keys.clone(),
            });
        }
        if let Some(id) = sdk_id {
            cfg.sdk_id = Some(id.to_owned());
        } else if cfg.sdk_id.is_none() {
            let entry = CacheSource {
                source: normalized,
                public_keys: keys,
            };
            if let Ok(Some(default_id)) =
                resolve_default_sdk_from_source(&entry, Some(&self.root), self.offline)
            {
                cfg.sdk_id = Some(default_id);
            }
        }
        if let Some(opt_in) = auto_fetch_sdk {
            cfg.auto_fetch_sdk = opt_in;
        }
        write_config(&self.root, &cfg)?;
        Ok(cfg)
    }

    /// Remove a configured binary cache source from `<store>/cache.json`.
    ///
    /// # Errors
    /// Fails if the source string is invalid or config cannot be saved.
    pub fn remove_cache(&self, source: &str) -> io::Result<bool> {
        let normalized = normalize_source(source)?;
        let mut cfg = read_config(&self.root)?;
        let before = cfg.caches.len();
        cfg.caches
            .retain(|entry| entry.source != normalized && entry.source != source.trim());
        let removed = cfg.caches.len() != before;
        if removed {
            write_config(&self.root, &cfg)?;
        }
        Ok(removed)
    }

    /// Update the pinned `sdk_id` and/or opt-in `auto_fetch_sdk` policy in `<store>/cache.json`.
    ///
    /// Pass `sdk_id: Some(Some("blake3-..."))` to pin, `Some(None)` to clear, or `None` to leave unchanged.
    ///
    /// # Errors
    /// Rejects invalid SDK digests or unwritable store config.
    pub fn set_sdk_policy(
        &self,
        sdk_id: Option<Option<&str>>,
        auto_fetch_sdk: Option<bool>,
    ) -> io::Result<CacheConfig> {
        let mut cfg = read_config(&self.root)?;
        if let Some(change) = sdk_id {
            if let Some(id) = change {
                validate_sdk_id(id)?;
                cfg.sdk_id = Some(id.to_owned());
            } else {
                cfg.sdk_id = None;
            }
        }
        if let Some(opt_in) = auto_fetch_sdk {
            cfg.auto_fetch_sdk = opt_in;
        }
        write_config(&self.root, &cfg)?;
        Ok(cfg)
    }

    /// Summarize the store's active native SDK mode and configured binary caches.
    ///
    /// # Errors
    /// Fails if cache configuration or environment overrides are invalid.
    pub fn cache_status(&self) -> io::Result<CacheStatus> {
        let effective = load_effective_cache(&self.root)?;
        let (mode, sdk_id, sdk_path) = match SdkMode::resolve(self) {
            Ok(SdkMode::HostTools) => ("host-tools".to_owned(), None, None),
            Ok(SdkMode::Local(sdk)) => (
                "local-sdk".to_owned(),
                Some(sdk.id().to_owned()),
                Some(sdk.dir().to_path_buf()),
            ),
            Ok(SdkMode::IdentityOnly(id)) => ("prebuilt-sdk-id".to_owned(), Some(id), None),
            Err(_) => ("unconfigured".to_owned(), effective.sdk_id, None),
        };
        Ok(CacheStatus {
            store: self.root.clone(),
            mode,
            sdk_id,
            sdk_path,
            auto_fetch_sdk: effective.auto_fetch_sdk,
            caches: effective.caches,
        })
    }

    /// Realize a native plan and export signed packages into `dir`.
    /// With `skip_toolkits`, clients assemble toolkits locally from verified dependencies.
    ///
    /// # Errors
    /// Rejects Linux image plans, invalid keys, legacy SHA-256 entries, or store destinations.
    pub fn push_cache(
        &self,
        plan: &Plan,
        dir: &Path,
        secret: &Path,
        set_default_sdk: bool,
        skip_toolkits: bool,
    ) -> io::Result<PushReport> {
        plan.validate()?;
        if plan
            .packages
            .iter()
            .any(|pkg| matches!(pkg.build, Build::Forge(_) | Build::Linux(_)))
        {
            return Err(Error::other(
                "expected native packages. Use lithra os push for Linux system images",
            ));
        }
        self.check_destination(dir)?;
        let (pair, public_key) = load_signer(secret)?;
        let mut sdk_mode = SdkMode::resolve(self)?;
        let realized = self.outputs_with_mode(plan, true, &mut sdk_mode, true)?;
        let sdk_id = sdk_mode.id().map(str::to_owned);
        if set_default_sdk && sdk_id.is_none() {
            return Err(Error::other(
                "--set-default-sdk requires a native SDK (not LITHRA_HOST_TOOLS=1)",
            ));
        }

        fs::create_dir_all(dir.join("entries"))?;
        fs::create_dir_all(dir.join("blobs"))?;
        let mut items = collect_push_items(plan, &realized, sdk_id.as_deref())?;
        if skip_toolkits {
            items.retain(|item| !matches!(item.pkg.build, Build::Toolkit));
        }
        let entries_dir = dir.join("entries");
        let blobs_dir = dir.join("blobs");
        let workers = thread::available_parallelism()
            .map_or(1, usize::from)
            .min(MAX_PUSH_WORKERS)
            .min(items.len().max(1));

        let outcomes = push_items_parallel(&items, workers, |item| {
            push_single_item(
                item,
                sdk_id.as_deref(),
                &entries_dir,
                &blobs_dir,
                &pair,
                &public_key,
            )
        })?;

        if set_default_sdk && let Some(id) = sdk_id.as_deref() {
            write_default_sdk_manifest(dir, id, &pair, &public_key)?;
        }

        let mut pushed = Vec::new();
        let mut skipped = Vec::new();
        for (name, did_push) in outcomes {
            if did_push {
                pushed.push(name);
            } else {
                skipped.push(name);
            }
        }
        Ok(PushReport {
            pushed,
            skipped,
            sdk_id,
        })
    }

    /// Explicitly pull and verify prebuilt native packages for `plan` into this store.
    ///
    /// Pure-Rust `Toolkit` roots are assembled locally if not present in the cache.
    /// Non-toolkit packages that miss the cache fail instead of invoking a compiler.
    ///
    /// # Errors
    /// Rejects untrusted signatures, corrupt archives, incompatible targets, or cache misses.
    pub fn pull_cache(
        &self,
        plan: &Plan,
        source: Option<&str>,
        public_keys: &[String],
        sdk_id_override: Option<&str>,
    ) -> io::Result<PullReport> {
        plan.validate()?;
        if plan
            .packages
            .iter()
            .any(|pkg| matches!(pkg.build, Build::Forge(_) | Build::Linux(_)))
        {
            return Err(Error::other(
                "expected native packages. Use lithra os pull for Linux system images",
            ));
        }

        let caches = if let Some(src) = source {
            let normalized = normalize_source(src)?;
            let keys = if public_keys.is_empty() {
                let effective = load_effective_cache(&self.root)?;
                effective
                    .caches
                    .into_iter()
                    .find(|c| c.source == normalized)
                    .map(|c| c.public_keys)
                    .ok_or_else(|| {
                        Error::other("supply --public for a cache source not in cache.json")
                    })?
            } else {
                parse_key_list(public_keys)?
            };
            vec![CacheSource {
                source: normalized,
                public_keys: keys,
            }]
        } else {
            let effective = load_effective_cache(&self.root)?;
            if effective.caches.is_empty() {
                return Err(Error::other(
                    "no binary caches configured; supply a cache source or run lithra cache add",
                ));
            }
            effective.caches
        };

        let sdk_id = if let Some(id) = sdk_id_override {
            validate_sdk_id(id)?;
            Some(id.to_owned())
        } else if env::var_os("LITHRA_HOST_TOOLS").is_some_and(|v| v == "1") {
            None
        } else if let Ok(mode) = SdkMode::resolve(self) {
            mode.id().map(str::to_owned)
        } else {
            resolve_default_sdk_id(&caches, &self.root, self.offline)?
        };

        let (pulled, reused, assembled) =
            self.pull_plan_entries(plan, sdk_id.as_deref(), &caches)?;
        Ok(PullReport {
            pulled,
            reused,
            assembled,
            sdk_id,
        })
    }

    /// Verify a prepared native SDK and export a signed SDK bundle into `dir`.
    ///
    /// # Errors
    /// Rejects incomplete or damaged SDKs, invalid keys, or store destinations.
    pub fn push_sdk(
        &self,
        dir: &Path,
        secret: &Path,
        sdk_dir: Option<&Path>,
        set_default: bool,
    ) -> io::Result<String> {
        self.check_destination(dir)?;
        let (pair, public_key) = load_signer(secret)?;
        let sdk = match sdk_dir {
            Some(path) => Sdk::open_at(path)?,
            None => Sdk::open(&self.root)?.ok_or_else(|| {
                Error::other(
                    "push-sdk requires a native SDK (unset LITHRA_HOST_TOOLS or pass --sdk)",
                )
            })?,
        };
        sdk.verify()?;
        let sdk_id = sdk.id().to_owned();
        let blobs_dir = dir.join("blobs");
        let manifests_dir = dir.join("sdks");
        fs::create_dir_all(&manifests_dir)?;
        let (archive_blake3, archive_size) = pack_tree_to_blob(sdk.root(), &blobs_dir, true)?;

        let mut manifest = SdkManifest {
            format: FORMAT_VERSION,
            os: OS.into(),
            arch: ARCH.into(),
            sdk_id: sdk_id.clone(),
            archive_blake3,
            archive_size,
            signatures: Vec::new(),
        };
        let msg = manifest.signing_message()?;
        let sig = sign_message(&pair, &public_key, &msg);
        let filename = format!("{sdk_id}.json");
        let manifest_path = manifests_dir.join(&filename);
        if manifest_path.try_exists()?
            && let Ok(existing) = serde_json::from_slice::<SdkManifest>(&fs::read(&manifest_path)?)
            && existing.matches_payload(&manifest)
        {
            manifest.signatures = existing.signatures;
            manifest
                .signatures
                .retain(|s| s.public_key != sig.public_key);
        }
        manifest.signatures.push(sig);
        write_json_atomic(&manifests_dir, &filename, &manifest)?;
        if set_default {
            write_default_sdk_manifest(dir, &sdk_id, &pair, &public_key)?;
        }
        Ok(sdk_id)
    }

    /// Opt-in verified SDK download: fetch, verify Ed25519 signature and full BLAKE3 SDK tree hash,
    /// and atomically publish the SDK to `output` (default `<store>/sdk`).
    ///
    /// # Errors
    /// Refuses existing destinations, untrusted signatures, corrupt archives, or digest mismatches.
    pub fn pull_sdk(
        &self,
        source: Option<&str>,
        public_keys: &[String],
        sdk_id: Option<&str>,
        output: Option<&Path>,
    ) -> io::Result<(String, PathBuf)> {
        let caches = if let Some(src) = source {
            let normalized = normalize_source(src)?;
            let keys = if public_keys.is_empty() {
                let effective = load_effective_cache(&self.root)?;
                effective
                    .caches
                    .into_iter()
                    .find(|c| c.source == normalized)
                    .map(|c| c.public_keys)
                    .ok_or_else(|| {
                        Error::other("supply --public for a cache source not in cache.json")
                    })?
            } else {
                parse_key_list(public_keys)?
            };
            vec![CacheSource {
                source: normalized,
                public_keys: keys,
            }]
        } else {
            let effective = load_effective_cache(&self.root)?;
            if effective.caches.is_empty() {
                return Err(Error::other(
                    "no binary caches configured; supply a cache source or run lithra cache add",
                ));
            }
            effective.caches
        };

        let destination = match output {
            Some(path) => {
                self.check_destination(path)?;
                path.to_path_buf()
            }
            None => self.root.join("sdk"),
        };
        let requested_id = match sdk_id {
            Some(id) => Some(id.to_owned()),
            None => load_effective_cache(&self.root)?.sdk_id,
        };
        let actual_id = pull_sdk_from_caches(
            &self.root,
            self.offline,
            &caches,
            requested_id.as_deref(),
            &destination,
        )?;
        Ok((actual_id, destination))
    }
}

struct PushItem<'a> {
    key: String,
    pkg: &'a Package,
    out: PathBuf,
    digest: String,
    plan_sha256: String,
}

fn collect_push_items<'a>(
    plan: &'a Plan,
    realized: &BTreeMap<&'a str, (PathBuf, String)>,
    sdk_id: Option<&str>,
) -> io::Result<Vec<PushItem<'a>>> {
    let mut items = Vec::with_capacity(plan.packages.len());
    let mut digests: BTreeMap<&str, &str> = BTreeMap::new();
    for pkg in &plan.packages {
        let (out, digest) = realized
            .get(pkg.name.as_str())
            .ok_or_else(|| Error::other(format!("missing realized output for {}", pkg.name)))?;
        if !digest.starts_with("blake3-") || digest.len() != 50 {
            return Err(Error::other(format!(
                "legacy SHA-256 store entry {} cannot be pushed; rebuild in a fresh store",
                pkg.name
            )));
        }
        let selection = plan.selection(&pkg.name);
        let plan_json = serde_json::to_vec_pretty(&selection)?;
        let mut dep_digests = Vec::with_capacity(pkg.dependencies.len());
        for dep in &pkg.dependencies {
            let d = digests
                .get(dep.as_str())
                .ok_or_else(|| Error::other("missing dependency digest"))?;
            dep_digests.push(*d);
        }
        let key = store_key(pkg, &selection, sdk_id, &plan_json, &dep_digests)?;
        digests.insert(pkg.name.as_str(), digest.as_str());
        items.push(PushItem {
            key,
            pkg,
            out: out.clone(),
            digest: digest.clone(),
            plan_sha256: plan_sha256_sri(&plan_json),
        });
    }
    Ok(items)
}

fn push_single_item(
    item: &PushItem<'_>,
    sdk_id: Option<&str>,
    entries_dir: &Path,
    blobs_dir: &Path,
    pair: &Ed25519KeyPair,
    public_key: &str,
) -> io::Result<(String, bool)> {
    let manifest_file = format!("{}.json", item.key);
    let manifest_path = entries_dir.join(&manifest_file);
    if manifest_path.try_exists()?
        && let Ok(existing) = serde_json::from_slice::<PackageManifest>(&fs::read(&manifest_path)?)
    {
        let already_signed = existing.key == item.key
            && existing.package == item.pkg.name
            && existing.version == item.pkg.version
            && existing.os == OS
            && existing.arch == ARCH
            && existing.sdk.as_deref() == sdk_id
            && existing.plan_sha256 == item.plan_sha256
            && existing.output_digest == item.digest
            && existing
                .signatures
                .iter()
                .any(|s| s.public_key == public_key)
            && verify_signatures(
                &existing.signing_message()?,
                &existing.signatures,
                &[public_key.to_owned()],
            )
            .is_ok()
            && verify_blob_file(
                &blobs_dir.join(format!("{}.tar.gz", existing.archive_blake3)),
                &existing.archive_blake3,
                existing.archive_size,
            )
            .is_ok();
        if already_signed {
            return Ok((item.pkg.name.clone(), false));
        }
    }

    let (archive_blake3, archive_size) = pack_tree_to_blob(&item.out, blobs_dir, false)?;
    let mut manifest = PackageManifest {
        format: FORMAT_VERSION,
        key: item.key.clone(),
        package: item.pkg.name.clone(),
        version: item.pkg.version.clone(),
        os: OS.into(),
        arch: ARCH.into(),
        sdk: sdk_id.map(str::to_owned),
        plan_sha256: item.plan_sha256.clone(),
        output_digest: item.digest.clone(),
        archive_blake3,
        archive_size,
        signatures: Vec::new(),
    };
    let msg = manifest.signing_message()?;
    let sig = sign_message(pair, public_key, &msg);
    if manifest_path.try_exists()?
        && let Ok(existing) = serde_json::from_slice::<PackageManifest>(&fs::read(&manifest_path)?)
        && existing.matches_payload(&manifest)
    {
        manifest.signatures = existing.signatures;
        manifest
            .signatures
            .retain(|s| s.public_key != sig.public_key);
    }
    manifest.signatures.push(sig);
    write_json_atomic(entries_dir, &manifest_file, &manifest)?;
    Ok((item.pkg.name.clone(), true))
}

fn push_items_parallel<T: Sync, R: Send + Sync>(
    items: &[T],
    workers: usize,
    work_fn: impl Fn(&T) -> io::Result<R> + Sync,
) -> io::Result<Vec<R>> {
    use std::sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    };
    let count = items.len();
    if count == 0 {
        return Ok(Vec::new());
    }
    if workers <= 1 || count == 1 {
        return items.iter().map(&work_fn).collect();
    }
    let next = AtomicUsize::new(0);
    let slots: Vec<OnceLock<io::Result<R>>> = (0..count).map(|_| OnceLock::new()).collect();
    let worker = || loop {
        let idx = next.fetch_add(1, Ordering::Relaxed);
        let Some(item) = items.get(idx) else {
            break;
        };
        if let Some(slot) = slots.get(idx) {
            let _ = slot.set(work_fn(item));
        }
    };
    thread::scope(|scope| {
        for _ in 1..workers {
            if thread::Builder::new().spawn_scoped(scope, worker).is_err() {
                break;
            }
        }
        worker();
    });
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .ok_or_else(|| Error::other("cache push worker failed"))?
        })
        .collect()
}
