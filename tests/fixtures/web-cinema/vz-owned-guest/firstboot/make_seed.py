"""Prepare deterministic NoCloud source files and independently verify ISO.
No VM, raw clone, image mount, network, login, packages or entitlement.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import stat
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parent
RESOURCE = ROOT.parent / "guest_owned_resource.py"
FIXTURE = ROOT / "guest-boot-proof.sh"
PROFILE_LINE = b"APPROVED_GUEST_PROFILE = None\n"
OWNED_PROFILE_LINE = b'APPROVED_GUEST_PROFILE = "mpw4-owned-firstboot-v1"\n'
MAX_SEED = 16 * 1024 * 1024


def expected_inputs():
    resource = RESOURCE.read_bytes()
    assert resource.count(PROFILE_LINE) == 1
    resource = resource.replace(PROFILE_LINE, OWNED_PROFILE_LINE)
    shell = FIXTURE.read_bytes()
    def blob(data):
        return base64.b64encode(data).decode("ascii")
    # JSON object syntax is a strict YAML subset and cloud-config still
    # has its required header; local tests can parse every field without
    # adding dependencies to the host.
    config = {
        "hostname": "mp-w4-owned", "manage_etc_hosts": False,
        "preserve_hostname": False, "disable_root": True, "ssh_pwauth": False,
        "ssh_deletekeys": True, "ssh_genkeytypes": [],
        "users": [{"name": "mpfixture", "gecos": "Owned one-shot renderer fixture",
                   "lock_passwd": True, "no_create_home": True,
                   "shell": "/usr/sbin/nologin", "sudo": False,
                   "groups": [], "ssh_authorized_keys": []}],
        "package_update": False, "package_upgrade": False,
        "package_reboot_if_required": False, "packages": [],
        "network": {"config": "disabled"},
        "write_files": [
            {"path": "/usr/local/libexec/mp-w4-boot-proof", "owner": "root:root",
             "permissions": "0755", "encoding": "b64", "content": blob(shell)},
            {"path": "/usr/local/libexec/mp-w4-owned-resource.py", "owner": "root:root",
             "permissions": "0644", "encoding": "b64", "content": blob(resource)}],
        "runcmd": [["/usr/local/libexec/mp-w4-boot-proof"]],
        "power_state": {"mode": "poweroff", "delay": "now", "timeout": 30,
                        "condition": True}
    }
    user = "#cloud-config\n" + json.dumps(config, sort_keys=True, indent=2) + "\n"
    return {
        "user-data": user.encode("ascii"),
        "meta-data": b"instance-id: iid-mpw4-owned-fedora45-firstboot-01\nlocal-hostname: mp-w4-owned\n",
        "network-config": b"version: 2\nethernets: {}\n"
    }


def verify_joliet(path, inputs):
    """Read only the bounded ISO9660/Joliet volume and exact root files."""
    return verify_joliet_bytes(path.read_bytes(), inputs)


def verify_joliet_bytes(data, inputs):
    assert 32768 < len(data) <= MAX_SEED and len(data) % 2048 == 0
    desc = []
    primary = 0
    terminated = False
    for sector in range(16, 32):
        b = data[sector * 2048:(sector + 1) * 2048]
        assert len(b) == 2048 and b[1:6] == b"CD001"
        if b[0] == 255:
            terminated = True
            break
        if b[0] == 1:
            primary += 1
            assert b[40:72].decode("ascii").rstrip("\x00 ") == "CIDATA"
        if b[0] == 2 and b[88:91] in (b"%/@", b"%/C", b"%/E"):
            desc.append(b)
    assert primary == 1 and terminated and len(desc) == 1
    b = desc[0]
    assert b[40:72].decode("utf-16be").rstrip("\x00 ") == "CIDATA"
    def extent(record):
        block, block_be = struct.unpack_from("<I", record, 2)[0], struct.unpack_from(">I", record, 6)[0]
        size, size_be = struct.unpack_from("<I", record, 10)[0], struct.unpack_from(">I", record, 14)[0]
        assert block == block_be and size == size_be and block * 2048 + size <= len(data)
        return data[block * 2048:block * 2048 + size]
    folder = extent(b[156:190])
    pos, seen = 0, {}
    while pos < len(folder):
        count = folder[pos]
        if count == 0:
            pos = ((pos // 2048) + 1) * 2048
            continue
        assert count >= 34 and pos + count <= len(folder)
        r = folder[pos:pos + count]
        assert 33 + r[32] <= len(r)
        ident = r[33:33 + r[32]]
        if ident not in (b"\x00", b"\x01"):
            assert not r[25] & 2
            name = ident.decode("utf-16be").removesuffix(";1")
            assert name in inputs and name not in seen
            seen[name] = extent(r)
        pos += count
    assert seen == inputs
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest(),
            "volume": "CIDATA", "exactFiles": {k: hashlib.sha256(v).hexdigest() for k,v in seen.items()},
            "mounted": False, "guestBooted": False}


def prepare(new_dir):
    """Future separately approved artifact creation in one private new dir.
    No raw image opened, copied or changed by this function."""
    p = Path(new_dir)
    assert p.is_absolute() and str(p).startswith("/Volumes/T7 Shield/dev-caches/")
    assert p.parent.resolve() == p.parent and not p.exists()
    p.mkdir(mode=0o700)
    inputs = expected_inputs()
    source = p / "seed-input"
    source.mkdir(mode=0o700)
    for name, data in inputs.items():
        with (source / name).open("xb") as f:
            f.write(data)
    assert set(x.name for x in source.iterdir()) == set(inputs)
    iso = p / "owned-cidata.iso"
    # Supported macOS ISO9660 with explicit Joliet volume/file names. Never
    # mount the result or add HFS/UDF/boot entries. No overwrite.
    subprocess.run(["/usr/bin/hdiutil", "makehybrid", "-iso", "-joliet",
                    "-iso-volume-name", "CIDATA", "-joliet-volume-name", "CIDATA",
                    "-o", str(iso), str(source)], check=True, timeout=30)
    assert iso.is_file() and not iso.is_symlink()
    output = verify_joliet(iso, inputs)
    final = p / "owned-cidata.img"
    assert not final.exists()
    iso.rename(final)
    final.chmod(0o400)
    return output


if __name__ == "__main__":
    if sys.argv[1:] == ["--source-only"]:
        data=expected_inputs()
        print(json.dumps({"exactSeedInputs": {k: hashlib.sha256(v).hexdigest() for k,v in data.items()},
                          "noSecretsOrNetwork": True, "seedCreated": False}, sort_keys=True))
    elif len(sys.argv) == 3 and sys.argv[1] == "--reviewed-seed-only":
        print(json.dumps(prepare(sys.argv[2]), sort_keys=True))
    else:
        raise SystemExit("REFUSED: use source-only or separately reviewed seed-only creation")
