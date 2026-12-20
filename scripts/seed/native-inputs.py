"""Populate a disconnected native SDK from the bundled recipes' release locks."""
import base64
import concurrent.futures
import hashlib
import io
import json
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path

cli, cache, root, offline = sys.argv[1:]
cache = Path(cache)
root = Path(root)


def fetch(url, digest, key):
    path = cache / key
    if not path.exists():
        if offline == "true":
            sys.exit(f"missing offline input {key}")
        with tempfile.NamedTemporaryFile(dir=cache) as tmp:
            subprocess.run(["curl", "-fsSL", "--retry", "2", "--proto", "=https",
                            "--max-time", "180", "-o", tmp.name, url], check=True)
            data = Path(tmp.name).read_bytes()
            if digest and hashlib.sha256(data).digest() != digest:
                sys.exit(f"source hash mismatch for {url}")
            path.write_bytes(data)
    data = path.read_bytes()
    if digest and hashlib.sha256(data).digest() != digest:
        sys.exit(f"source hash mismatch for {url}")
    return data


def release(name, kind):
    plan = json.loads(subprocess.check_output([cli, "plan", name]))
    src = plan["packages"][-1]["build"][kind]
    key = base64.urlsafe_b64encode(hashlib.sha256(src["sha256"].encode()).digest()).decode().rstrip("=")
    data = fetch(src["url"], base64.b64decode(src["sha256"].removeprefix("sha256-")), key)
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        lock = "Cargo.lock" if kind == "Cargo" else "go.sum"
        member, = [m for m in archive if m.name.count("/") == 1 and m.name.endswith("/" + lock)]
        return archive.extractfile(member).read()


def crate(item):
    package, checksum = item
    name, version = package
    directory = f"{name}-{version}"
    filename = directory + ".crate"
    data = fetch(f"https://static.crates.io/crates/{name}/{filename}", bytes.fromhex(checksum), filename)
    dest = root / "vendor" / directory
    dest.mkdir()
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for member in archive:
            if not member.name.startswith(directory + "/") or not (member.isfile() or member.isdir()):
                sys.exit(f"unexpected crate entry {member.name}")
            member.name = member.name[len(directory) + 1:]
            archive.extract(member, dest, filter="data")
    (dest / ".cargo-checksum.json").write_text(json.dumps({"files": {}, "package": checksum}))


def module(item):
    name, version = item
    if not re.fullmatch(r"[a-z0-9][a-z0-9._/-]*", name) or ".." in name or not re.fullmatch(r"v[0-9a-z.-]+", version):
        sys.exit("unsupported module name or version")
    path = f"{name}/@v/{version}"
    dest = root / "proxy" / path
    dest.parent.mkdir(parents=True, exist_ok=True)
    for ext in (".zip", ".mod"):
        data = fetch(f"https://proxy.golang.org/{path}{ext}", None, path.replace("/", "_") + ext)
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
        Path(str(dest) + ext).write_bytes(data)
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
print(f"Checking {len(crates)} crates and {len(modules)} modules", flush=True)
(root / "vendor").mkdir()
with concurrent.futures.ThreadPoolExecutor(6) as pool:
    list(pool.map(module, modules))
    list(pool.map(crate, crates.items()))
