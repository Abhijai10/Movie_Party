"""Read-only gate for the single signed Fedora generic aarch64 image.

This does NOT download, repair, convert, install, boot or execute an image.
The future converter must still run its own read-only consistency check and
independent byte-equivalence verification. No arbitrary image is accepted.
"""
import hashlib
import json
import os
from pathlib import Path
import stat
import struct
import sys

IMAGE_NAME = "Fedora-Cloud-Base-Generic-45-1.4.aarch64.qcow2"
EXPECTED_SIZE = 596_705_280
EXPECTED_SHA256 = "1632acc8bc14d45b6c9596a0acc71b070d3748d1abdcf1a519be5c983bb0286c"
MAX_RAW_BYTES = 8 * 1024**3
MAX_CLUSTER_BYTES = 2 * 1024**2
SIGNED_META_SIGNER = "4F50A6114CD5C6976A7F1179655A4B02F577861E"


def require(condition, name):
    if not condition:
        raise ValueError(name)


def parse_header(prefix, physical_bytes):
    """Reject backing files, external data, encryption, snapshots and all
    optional format features except the reviewed descriptive feature table.
    Based on QEMU's official QCOW2 format specification. This is an early
    constraint, not a full parser or integrity checker."""
    require(len(prefix) >= 72, "header-short")
    (magic, version, backing_offset, backing_length, cluster_bits, size,
     encryption, l1_size, l1_offset, refs_offset, refs_clusters,
     snapshots, snapshot_offset) = struct.unpack_from(">4sIQIIQIIQQIIQ", prefix)
    require(magic == b"QFI\xfb" and version in (2, 3), "format")
    require(backing_offset == backing_length == 0, "backing-file")
    require(9 <= cluster_bits <= 21, "cluster")
    cluster = 1 << cluster_bits
    require(cluster <= len(prefix) and cluster <= physical_bytes, "cluster-short")
    require(512 <= size <= MAX_RAW_BYTES and size % 512 == 0, "virtual-size")
    require(encryption == 0, "encryption")
    require(snapshots == snapshot_offset == 0, "snapshots")
    require(l1_size > 0 and refs_clusters > 0, "metadata-empty")
    for offset, extent in ((l1_offset, l1_size * 8),
                           (refs_offset, refs_clusters * cluster)):
        require(offset >= cluster and offset % cluster == 0
                and extent <= physical_bytes - offset, "metadata-range")
    header_end = 72
    if version == 3:
        require(len(prefix) >= 104, "v3-header-short")
        incompatible, compatible, autoclear, refcount_order, header_end = (
            struct.unpack_from(">QQQII", prefix, 72))
        # No dirty/corrupt/external-data/compression-type/extended-L2 or
        # unreviewed feature semantics; no repair or security-policy fallback.
        require(incompatible == compatible == autoclear == 0, "feature-bitmap")
        require(refcount_order == 4, "refcount-order")
        require(header_end == 104 or (header_end == 112 and prefix[104:112] == b"\0" * 8),
                "unreviewed-header")
    require(header_end <= cluster - 8, "header-range")
    offset = header_end
    found_end = False
    seen = set()
    while offset <= cluster - 8:
        kind, length = struct.unpack_from(">II", prefix, offset)
        offset += 8
        if kind == 0:
            require(length == 0, "extension-end")
            found_end = True
            break
        # Only descriptive QEMU feature names. A backing/data-file or crypto
        # extension, bitmap table, unknown extension or duplicate is refused.
        require(kind == 0x6803F857 and kind not in seen and length % 48 == 0,
                "unreviewed-extension")
        seen.add(kind)
        aligned = (length + 7) & ~7
        require(aligned <= cluster - offset, "extension-range")
        offset += aligned
    require(found_end, "extension-terminator")
    return {"format": "qcow2", "version": version, "virtualBytes": size,
            "clusterBytes": cluster, "backingFile": False, "externalData": False,
            "encryption": False, "snapshots": 0, "featureBitmaps": 0}


def verify_exact(path):
    """Open only the exact immutable vendor basename under private T7
    scratch; hash ALL signed bytes before parsing any image fields."""
    path = Path(path)
    require(path.is_absolute() and path.name == IMAGE_NAME
            and str(path).startswith("/Volumes/T7 Shield/dev-caches/")
            and path.resolve(strict=True) == path, "path")
    before = path.lstat()
    require(stat.S_ISREG(before.st_mode) and before.st_nlink == 1
            and before.st_uid == os.getuid() and before.st_size == EXPECTED_SIZE
            and before.st_mode & 0o222 == 0, "file")
    digest = hashlib.sha256()
    prefix = bytearray()
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), "rb") as src:
        opened = os.fstat(src.fileno())
        require((opened.st_dev, opened.st_ino, opened.st_size) ==
                (before.st_dev, before.st_ino, before.st_size), "file-changed")
        remaining = EXPECTED_SIZE
        while remaining:
            chunk = src.read(min(1024**2, remaining))
            require(chunk, "short-read")
            digest.update(chunk)
            if len(prefix) < MAX_CLUSTER_BYTES:
                prefix.extend(chunk[:MAX_CLUSTER_BYTES - len(prefix)])
            remaining -= len(chunk)
        require(not src.read(1) and digest.hexdigest() == EXPECTED_SHA256, "signed-hash")
        after = os.fstat(src.fileno())
        require((after.st_dev, after.st_ino, after.st_size, after.st_mtime_ns,
                 after.st_ctime_ns, after.st_nlink) ==
                (opened.st_dev, opened.st_ino, opened.st_size, opened.st_mtime_ns,
                 opened.st_ctime_ns, opened.st_nlink), "file-mutated")
    return {"signedBytes": EXPECTED_SIZE, "signedSHA256": EXPECTED_SHA256,
            "metadataSigner": SIGNED_META_SIGNER, **parse_header(prefix, EXPECTED_SIZE),
            "conversionReady": False, "bootReady": False}


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: qcow2_preflight.py EXACT_READONLY_VENDOR_FILE")
    try:
        print(json.dumps(verify_exact(sys.argv[1]), sort_keys=True))
    except (OSError, ValueError, struct.error) as exc:
        raise SystemExit("REFUSED: " + str(exc)) from None
