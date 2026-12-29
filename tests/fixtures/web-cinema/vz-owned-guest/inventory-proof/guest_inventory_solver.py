"""Exact owned Fedora guest RPM inventory and metadata-only DNF5 solve.
No RPMs, external network, real account, packages installed, filelist fallback.
Tracked profile disabled; later reviewed derivative pins payload digest.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import selectors
import signal
import subprocess
import time

APPROVED_METADATA_MANIFEST_SHA = None
MAX_OUTPUT = 256 * 1024
MAX_INVENTORY = 128 * 1024
WORK = Path("/var/tmp/mpw4-owned-solver")
MAX_WORK_BYTES = 768 * 1024**2
MOUNT = Path("/run/mpw4-owned-metadata")
TARGET = "chromium-0:159.0.8154.112-1.fc45.aarch64"


def sha(data): return hashlib.sha256(data).hexdigest()


def work_guard():
    volume=os.statvfs(WORK)
    if volume.f_bavail*volume.f_frsize<1024**3:
        raise ValueError("guest-free-space")
    total=0; count=0
    for path in WORK.rglob("*"):
        count+=1
        if count>2048 or path.is_symlink():raise ValueError("guest-work-paths")
        if path.is_file():total+=path.stat().st_size
        if total>MAX_WORK_BYTES:raise ValueError("guest-work-size")


def dnf_limits():
    resource.setrlimit(resource.RLIMIT_CORE,(0,0))
    resource.setrlimit(resource.RLIMIT_AS,(1280*1024**2,1280*1024**2))
    resource.setrlimit(resource.RLIMIT_FSIZE,(256*1024**2,256*1024**2))


def run_owned(args, limit=MAX_OUTPUT, seconds=30):
    """Bounded fixed process output, no interactive input; own guest child
    process group only. Commands come from fixed call sites, not metadata."""
    env = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "HOME": str(WORK), "LANG": "C", "LC_ALL": "C"}
    p=subprocess.Popen(args,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,
                       stderr=subprocess.STDOUT,start_new_session=True,cwd=WORK,
                       preexec_fn=dnf_limits if args[0]=="/usr/bin/dnf5" else None)
    data=bytearray();deadline=time.monotonic()+seconds;next_guard=time.monotonic()
    try:
        os.set_blocking(p.stdout.fileno(),False)
        with selectors.DefaultSelector() as sel:
            sel.register(p.stdout,selectors.EVENT_READ)
            while True:
                now=time.monotonic()
                if now>=deadline:raise TimeoutError("owned-command-time")
                if now>=next_guard:
                    work_guard();next_guard=now+1
                ready=sel.select(.1)
                if ready:
                    try:chunk=os.read(p.stdout.fileno(),16384)
                    except BlockingIOError:continue
                    if not chunk:break
                    if len(data)+len(chunk)>limit:raise ValueError("owned-command-output")
                    data.extend(chunk)
            code=p.wait(timeout=2)
        return code,bytes(data)
    finally:
        if p.poll() is None:
            os.killpg(p.pid,signal.SIGTERM)
            try:p.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(p.pid,signal.SIGKILL);p.wait(timeout=2)


def inventory_bytes(raw):
    if not 0<len(raw)<=MAX_INVENTORY:raise ValueError("inventory-size")
    rows=raw.decode("ascii").splitlines()
    if not 10<=len(rows)<=2048:raise ValueError("inventory-count")
    seen=set()
    for row in rows:
        fields=row.split("\t")
        if len(fields)!=5:raise ValueError("inventory-fields")
        name,epoch,version,release,arch=fields
        if not re.fullmatch(r"[a-zA-Z0-9_.+-]+",name) or not epoch.isdecimal():
            raise ValueError("inventory-name")
        for v in (version,release):
            if not re.fullmatch(r"[a-zA-Z0-9_.+~^%-]+",v):raise ValueError("inventory-version")
        if arch not in ("aarch64","noarch") and not (name=="gpg-pubkey" and arch=="(none)"):
            raise ValueError("inventory-arch")
        if row in seen:raise ValueError("inventory-duplicate")
        seen.add(row)
    return ("\n".join(sorted(rows))+"\n").encode("ascii")


def read_inventory():
    code,raw=run_owned(["/usr/bin/rpm","-qa","--qf","%{NAME}\t%{EPOCHNUM}\t%{VERSION}\t%{RELEASE}\t%{ARCH}\n"],
                       limit=MAX_INVENTORY,seconds=15)
    if code:raise ValueError("inventory-rpm-query")
    return inventory_bytes(raw)


def checked_copy(src,dest,size,wanted):
    if not src.is_file() or src.is_symlink():raise ValueError("input-file")
    if not 0<size<=16*1024*1024 or src.stat().st_size!=size:raise ValueError("input-size")
    h=hashlib.sha256()
    total=0
    with src.open("rb") as f,dest.open("xb") as out:
        while True:
            data=f.read(1024*1024)
            if not data:break
            total+=len(data)
            if total>size:raise ValueError("input-overlong")
            h.update(data);out.write(data)
    if total!=size or h.hexdigest()!=wanted:raise ValueError("input-hash")
    dest.chmod(0o400)


def validate_manifest(raw):
    if APPROVED_METADATA_MANIFEST_SHA is None or sha(raw)!=APPROVED_METADATA_MANIFEST_SHA or len(raw)>16*1024:
        raise ValueError("manifest-profile")
    x=json.loads(raw)
    if x.get("target")!=TARGET or set(x.get("repos",{}))!={"base","updates"}:
        raise ValueError("manifest-target")
    if len(x["repos"])!=2:raise ValueError("manifest-repos")
    return x


def local_repositories(manifest):
    repo_root=WORK/"repo"
    (repo_root/"base/repodata").mkdir(parents=True);(repo_root/"updates/repodata").mkdir(parents=True)
    for key in ("base","updates"):
        row=manifest["repos"][key]
        href=row["primaryHref"]
        if not re.fullmatch(r"repodata/[0-9a-f]{64}-primary\.xml\.zst",href):
            raise ValueError("primary-path")
        if href.split("/")[1].split("-")[0]!=row["primarySHA256"]:
            raise ValueError("primary-hash-path")
        checked_copy(MOUNT/(key+"-repomd.xml"),repo_root/key/"repodata/repomd.xml",row["repomdBytes"],row["repomdSHA256"])
        checked_copy(MOUNT/(key+"-primary.zst"),repo_root/key/href,row["primaryBytes"],row["primarySHA256"])
    return repo_root


def config(repo_root):
    for name in ("repos","cache","system-cache","state","logs"):(WORK/name).mkdir()
    # Fedora official repomd chain was independently verified against its
    # HTTPS MirrorManager's SHA256/SHA512; detached repomd signatures absent.
    # Never disable existing verification. Enforce package and local package
    # GPG checks; no RPM payload is present or consumed in this simulation.
    conf=f"""[main]
reposdir={WORK}/repos
cachedir={WORK}/cache
system_cachedir={WORK}/system-cache
persistdir={WORK}/state
logdir={WORK}/logs
plugins=False
optional_metadata_types=
zchunk=False
install_weak_deps=False
best=True
skip_if_unavailable=False
pkg_gpgcheck=True
localpkg_gpgcheck=True
color=never
"""
    text=""
    for key in ("base","updates"):
        text+=f"""[mpw4-{key}]
name=Owned Fedora 45 {key}
baseurl=file://{repo_root}/{key}
enabled=True
pkg_gpgcheck=True
skip_if_unavailable=False
metadata_expire=never
"""
    (WORK/"dnf.conf").write_text(conf)
    (WORK/"repos/owned.repo").write_text(text)


def emit(fd,raw):
    view=memoryview(raw)
    while view:
        n=os.write(fd,view)
        if n<=0:raise OSError("serial-write")
        view=view[n:]


def emit_bytes(fd,label,raw):
    """ASCII base64 chunks with exact SHA and sequence; independent host
    parser will not treat a truncated/ambiguous result as completion."""
    encoded=base64.b64encode(raw).decode("ascii")
    chunks=[encoded[i:i+768] for i in range(0,len(encoded),768)]
    emit(fd,f"MPW4_{label}_BEGIN bytes={len(raw)} sha256={sha(raw)} chunks={len(chunks)}\n".encode())
    for i,chunk in enumerate(chunks):
        emit(fd,f"MPW4_{label}_PART {i} {chunk}\n".encode())
    emit(fd,f"MPW4_{label}_END\n".encode())


def main():
    if APPROVED_METADATA_MANIFEST_SHA is None:raise ValueError("unreviewed-profile")
    if os.getuid()!=0 or os.uname().machine!="aarch64":raise ValueError("guest-identity")
    if {x.name for x in Path("/sys/class/net").iterdir()}!={"lo"}:raise ValueError("unexpected-nic")
    release=Path("/etc/os-release").read_text().splitlines()
    if "ID=fedora" not in release or not any(x in release for x in ("VERSION_ID=45",'VERSION_ID="45"')):
        raise ValueError("stock-fedora45")
    os.mkdir(WORK,0o700);os.mkdir(MOUNT,0o700);work_guard()
    fd=None
    for dev in ("/dev/hvc0","/dev/ttyAMA0","/dev/ttyS0"):
        if Path(dev).is_char_device():
            fd=os.open(dev,os.O_WRONLY|os.O_NOCTTY);break
    if fd is None:raise ValueError("serial-device")
    mounted=False
    try:
        code,b=run_owned(["/usr/sbin/getenforce"],limit=1024,seconds=5)
        if code or b.strip()!=b"Enforcing":raise ValueError("stock-selinux")
        code,device=run_owned(["/usr/sbin/blkid","-L","MPW4META"],limit=1024,seconds=5)
        dev=device.decode("ascii").strip()
        if code or not re.fullmatch(r"/dev/vd[a-z][0-9]*",dev) or not Path(dev).is_block_device():
            raise ValueError("metadata-device")
        code,ro=run_owned(["/usr/sbin/blockdev","--getro",dev],limit=1024,seconds=5)
        if code or ro.strip()!=b"1":raise ValueError("metadata-not-readonly")
        code,_=run_owned(["/usr/bin/mount","-t","iso9660","-o","ro,nosuid,nodev,noexec",dev,str(MOUNT)],seconds=10)
        if code:raise ValueError("metadata-mount")
        mounted=True
        code,opts=run_owned(["/usr/bin/findmnt","-n","-o","OPTIONS","--target",str(MOUNT)],limit=1024,seconds=5)
        if code or not {"ro","nosuid","nodev","noexec"}<=set(opts.decode().strip().split(",")):
            raise ValueError("metadata-mount-flags")
        expected={"manifest.json","base-repomd.xml","base-primary.zst","updates-repomd.xml","updates-primary.zst"}
        if {x.name for x in MOUNT.iterdir()}!=expected:raise ValueError("payload-members")
        manifest_raw=(MOUNT/"manifest.json").read_bytes()
        manifest=validate_manifest(manifest_raw);repo_root=local_repositories(manifest);config(repo_root)
        before=read_inventory();emit_bytes(fd,"RPM_INVENTORY",before)
        if any(row.startswith(b"chromium\t") for row in before.splitlines()):raise ValueError("unexpected-installed-chromium")
        dnf=["/usr/bin/dnf5","--config="+str(WORK/"dnf.conf"),"--releasever=45"]
        code,report=run_owned(dnf+["makecache"],seconds=65)
        emit_bytes(fd,"DNF_METADATA",report)
        emit(fd,f"MPW4_DNF_METADATA_EXIT={code}\n".encode())
        # If primary-only loading needs filelists or modules, report that
        # exact real refusal. No automatic extra metadata or network calls.
        solve_code=-1
        if code==0:
            solve_code,report=run_owned(dnf+["--setopt=cacheonly=all","--assumeno","install","--no-allow-downgrade",TARGET],seconds=65)
            emit_bytes(fd,"DNF_SOLVE",report)
        emit(fd,f"MPW4_DNF_SOLVE_EXIT={solve_code}\n".encode())
        after=read_inventory()
        if after!=before:raise ValueError("rpm-state-mutated")
        if any(p.suffix==".rpm" for p in WORK.rglob("*")):raise ValueError("unexpected-rpm")
        emit(fd,f"MPW4_RPM_INVENTORY_UNCHANGED sha256={sha(before)}\n".encode())
        emit(fd,b"MPW4_INVENTORY_SOLVER_EVIDENCE_CAPTURED_NO_INSTALL\n")
    except (ValueError,OSError,TimeoutError,subprocess.SubprocessError) as exc:
        message=str(exc)
        code=message if re.fullmatch(r"[a-zA-Z0-9_-]{1,80}",message) else type(exc).__name__
        emit(fd,f"MPW4_INVENTORY_SOLVER_REFUSED {code}\n".encode())
        raise
    finally:
        if mounted:
            try:
                p=subprocess.run(["/usr/bin/umount",str(MOUNT)],stdin=subprocess.DEVNULL,
                                 stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=10)
                if p.returncode:emit(fd,b"MPW4_METADATA_UNMOUNT_REFUSED\n")
            except subprocess.SubprocessError:
                emit(fd,b"MPW4_METADATA_UNMOUNT_REFUSED\n")
        os.close(fd)

if __name__=="__main__":main()
