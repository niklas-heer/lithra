"""Populate a disconnected native SDK from the bundled recipes' release locks."""
import base64
import concurrent.futures
import hashlib
import io
import json
import os
import re
import sys
import tarfile
import tomllib
import zipfile
from pathlib import Path

os.umask(0o022)
verify_only = sys.argv[1] == "verify"
root = Path("/work/sdk/root")
pending = Path("/work/new")
requests = {}
inputs = {}


def require(key, url):
    if Path(key).name != key or key in ("", ".", ".."):
        sys.exit("invalid input name")
    if requests.setdefault(key, url) != url:
        sys.exit(f"conflicting URLs for {key}")
    path = pending / key
    if not path.exists():
        path = Path("/sources") / key
    if path.is_file() and not path.is_symlink():
        inputs[key] = path
    elif path.exists() or path.is_symlink():
        sys.exit(f"expected regular file for {key}")


def request_missing():
    # Only the parent CLI can fetch. Never parse a partial set of releases.
    missing = {key: url for key, url in requests.items() if key not in inputs}
    if missing:
        print(json.dumps(missing))
        sys.exit(0)


def read(key, digest):
    data = inputs[key].read_bytes()
    if hashlib.sha256(data).digest() != digest:
        sys.exit(f"SHA-256 mismatch for {key}")
    return data


go = """f4ff5b5eb3a3cae1c993723f3eab519c5bae18866b5e5f96fe1102f0cb5c3e52 go1.4 go1.4-bootstrap-20171003
a1a48b23afb206f95e7bbaa9b898d965f90826f6f1d1fc0c1d784ada0cd300fd go1.17.13 go1.17.13.src
1aef321a0e3e38b7e91d2d7eb64040666cabdcc77d383de3c9522d0d69b67f4e go1.20.14 go1.20.14.src
e1cce9379a24e895714a412c7ddd157d2614d9edbe83a84449b6e1840b4f1226 go1.23.12 go1.23.12.src"""
toolchains = [line.split() for line in go.splitlines()]
for _, version, archive in toolchains:
    require(version, f"https://dl.google.com/go/{archive}.tar.gz")
releases = {}
for name, (url, pin) in json.loads(Path("/work/releases.json").read_text()).items():
    key = base64.urlsafe_b64encode(hashlib.sha256(pin.encode()).digest()).decode().rstrip("=")
    require(key, url)
    releases[name] = key, base64.b64decode(pin.removeprefix("sha256-"), validate=True)
request_missing()


def release(name, kind):
    data = read(*releases[name])
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        lock = "Cargo.lock" if kind == "Cargo" else "go.sum"
        member, = [m for m in archive if m.name.count("/") == 1 and m.name.endswith("/" + lock)]
        return archive.extractfile(member).read()


def crate(item):
    package, checksum = item
    name, version = package
    directory = f"{name}-{version}"
    filename = directory + ".crate"
    data = read(filename, bytes.fromhex(checksum))
    if verify_only:
        return
    dest = root / "vendor" / directory
    dest.mkdir()
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for member in archive:
            if not member.name.startswith(directory + "/") or not (member.isfile() or member.isdir()):
                sys.exit(f"unexpected crate entry {member.name}")
            member.name = member.name[len(directory) + 1:]
            archive.extract(member, dest, filter="data")
    (dest / ".cargo-checksum.json").write_text(json.dumps({"files": {}, "package": checksum}))


def module_path(item):
    name, version = item
    if not re.fullmatch(r"[a-z0-9][a-z0-9._/-]*", name) or ".." in name or not re.fullmatch(r"v[0-9a-z.-]+", version):
        sys.exit("unsupported module name or version")
    return f"{name}/@v/{version}"


def module(item):
    name, version = item
    path = module_path(item)
    dest = root / "proxy" / path
    if not verify_only:
        dest.parent.mkdir(parents=True, exist_ok=True)
    for ext in (".zip", ".mod"):
        data = inputs[path.replace("/", "_") + ext].read_bytes()
        if ext == ".zip":
            with zipfile.ZipFile(io.BytesIO(data)) as archive:
                files = [(f, hashlib.sha256(archive.read(f)).hexdigest()) for f in archive.namelist()]
            key = version
        else:
            files = [("go.mod", hashlib.sha256(data).hexdigest())]
            key = version + "/go.mod"
        lines = "".join(f"{digest}  {f}\n" for f, digest in sorted(files))
        actual = "h1:" + base64.b64encode(hashlib.sha256(lines.encode()).digest()).decode()
        if sums[name, key] != actual:
            sys.exit(f"go.sum mismatch for {path}{ext}")
        if not verify_only:
            Path(str(dest) + ext).write_bytes(data)
    if not verify_only:
        Path(str(dest) + ".info").write_text(json.dumps({"Version": version}))


crates = {}
for recipe in ("bat", "fd", "ripgrep"):
    for pkg in tomllib.loads(release(recipe, "Cargo").decode())["package"]:
        if "source" not in pkg:
            continue
        key = pkg["name"], pkg["version"]
        if pkg["source"] != "registry+https://github.com/rust-lang/crates.io-index" or not all(
                re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.+-]*", field) for field in key):
            sys.exit("unsupported registry package")
        if crates.setdefault(key, pkg["checksum"]) != pkg["checksum"]:
            sys.exit("conflicting crate checksums")

sums = {(name, version): digest for name, version, digest in
        (line.split() for line in release("fzf", "Go").decode().splitlines())}
modules = [key for key in sums if not key[1].endswith("/go.mod")]
for name, version in crates:
    filename = f"{name}-{version}.crate"
    require(filename, f"https://static.crates.io/crates/{name}/{filename}")
for item in modules:
    path = module_path(item)
    for ext in (".zip", ".mod"):
        require(path.replace("/", "_") + ext, f"https://proxy.golang.org/{path}{ext}")
request_missing()

print(f"Checking {len(crates)} crates and {len(modules)} modules", file=sys.stderr)
for digest, version, _ in toolchains:
    data = read(version, bytes.fromhex(digest))
    if not verify_only:
        Path("/work/go", version).write_bytes(data)
if not verify_only:
    (root / "vendor").mkdir()
with concurrent.futures.ThreadPoolExecutor(6) as pool:
    list(pool.map(module, modules))
    list(pool.map(crate, crates.items()))
print("{}")
