"""Populate a newly formatted BusyBox FAT32 volume with the x86-64 EFI fallback path."""

import hashlib
from pathlib import Path
import shutil
import struct
import subprocess


def entry(name, cluster, length=0):
    # Short name, attributes, first cluster (high and low words), file size.
    return struct.pack(
        "<11sB8xH4xHI", name.ljust(11), 32 if length else 16,
        cluster >> 16, cluster & 65535, length,
    )


source = Path("/tmp/BOOTX64.EFI")
size = source.stat().st_size
with source.open("rb") as kernel:
    header = kernel.read(4096)
    if len(header) < 64 or header[:2] != b"MZ":
        raise SystemExit("Missing EFI header")
    pe = struct.unpack_from("<I", header, 60)[0]
    if header[pe : pe + 6] != b"PE\0\0\x64\x86" or header[pe + 92 : pe + 94] != b"\x0a\0":
        raise SystemExit("Expected an x86-64 EFI application")
    kernel.seek(0)
    serial = hashlib.file_digest(kernel, "sha256").digest()[:4]

with open("volume", "xb") as disk:
    disk.truncate(256 * 1024 * 1024)
subprocess.run(["/sdk/bin/busybox", "mkfs.vfat", "-n", "LITHRA", "volume"], check=True)

with open("volume", "r+b") as disk:
    boot = disk.read(512)
    sector, per_cluster, reserved, fats = struct.unpack_from("<HBHB", boot, 11)
    total, fat_sectors = struct.unpack_from("<II", boot, 32)
    root, info, backup = struct.unpack_from("<IHH", boot, 44)
    if ((sector, per_cluster, reserved, fats, root, info, backup) != (512, 1, 6, 2, 2, 1, 3)
            or total != 524288 or boot[82:90] != b"FAT32   "):
        raise SystemExit("Unexpected BusyBox FAT32 layout")
    data = reserved + fats * fat_sectors
    # The root occupies cluster 2, EFI and BOOT occupy 3 and 4, and the file starts at 5.
    used = 3 + (size + sector - 1) // sector
    free = total - data - used
    if free < 1 or (used + 2) * 4 > fat_sectors * sector:
        raise SystemExit("EFI application exceeds the boot volume")
    for start in (0, backup):
        disk.seek(start * sector + 67)
        disk.write(serial)
        disk.seek((start + info) * sector + 488)
        disk.write(struct.pack("<II", free, used + 2))

    # Leave the formatter's reserved entries and root intact in both FATs.
    end = 0x0FFFFFFF
    chain = struct.pack(f"<{used - 1}I", end, end, *range(6, used + 2), end)
    for index in range(fats):
        disk.seek((reserved + index * fat_sectors) * sector + 3 * 4)
        disk.write(chain)
    disk.seek(data * sector + 32)  # Keep the volume label.
    disk.write(entry(b"EFI", 3))
    disk.seek((data + 1) * sector)
    disk.write(entry(b".", 3) + entry(b"..", 0) + entry(b"BOOT", 4))
    disk.seek((data + 2) * sector)
    disk.write(entry(b".", 4) + entry(b"..", 3) + entry(b"BOOTX64 EFI", 5, size))
    disk.seek((data + 3) * sector)
    with source.open("rb") as kernel:
        shutil.copyfileobj(kernel, disk)
