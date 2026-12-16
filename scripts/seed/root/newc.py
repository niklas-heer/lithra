"""Write a Linux initramfs using the builder's own Python standard library."""

import os
import shutil
import stat
import sys


def header(ino, name, mode, size, major=0, minor=0):
    if size > 0xFFFFFFFF:
        raise ValueError(f"{name!r} is too large for newc")
    fields = (ino, mode, 0, 0, 1, 1704067200, size, 0, 0, major, minor, len(name) + 1, 0)
    output.write(b"070701" + b"".join(b"%08x" % field for field in fields))
    output.write(name + b"\0")
    output.write(b"\0" * (-(111 + len(name)) % 4))


def entries(path):
    # Yield parents first. Never descend into links, even absolute directory links.
    for name in sorted(os.listdir(path)):
        entry = os.path.join(path, name)
        info = os.lstat(entry)
        yield entry, info
        if stat.S_ISDIR(info.st_mode):
            yield from entries(entry)


output = sys.stdout.buffer
for inode, (path, info) in enumerate(entries(b"."), 1):
    mode = info.st_mode
    if stat.S_ISREG(mode):
        size = info.st_size
        header(inode, path, mode, size)
        with open(path, "rb") as source:
            shutil.copyfileobj(source, output)
    elif stat.S_ISLNK(mode):
        target = os.readlink(path)
        size = len(target)
        header(inode, path, mode, size)
        output.write(target)
    elif stat.S_ISDIR(mode):
        header(inode, path, mode, 0)
        if path == b"./dev":
            # Replacing the kernel's default initramfs also replaces its console.
            header(0xFFFFFFFF, b"./dev/console", stat.S_IFCHR | 0o600, 0, 5, 1)
        continue
    else:
        raise ValueError(f"unsupported initramfs entry {path!r}")
    output.write(b"\0" * (-size % 4))
header(0, b"TRAILER!!!", 0, 0)
