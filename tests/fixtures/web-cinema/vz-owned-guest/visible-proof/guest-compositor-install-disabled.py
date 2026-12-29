"""Exact eleven signed compositor packages, no graphics, no NIC, no provider.
Optional install only in reviewed derivative of this disabled fixture.
"""
import os,re,json,subprocess
from pathlib import Path
import guest_signed_closure as support
from fresh_serial_evidence import SerialSpool
APPROVED_EXACT_COMPOSITOR_INSTALL=False
LOCK_SHA="6b09dfaec70d10c93ee6d19c6d04699645a861a94fdd695ffc58fe10f9e24c09"
BASE_SHA="446d77b9e07d393ae015813f43b71e51c88e9a14869e7f8c0f3a0a26664996e5"
KEY_SHA="846912c73a910dab32da8ef0c0d68cb89d11ff514f598d2d1dd96d04d58b2425"
KEY_FPR="4f50a6114cd5c6976a7f1179655a4b02f577861e"
REQ_NAMES={"weston","weston-libs","libdisplay-info","libevdev","libglvnd-gles","libinput","libseat","libwacom","libwacom-data","libwayland-server","mtdev"}
require=support.require
sha=support.sha
def expected(before,lock):
    require(len(before)==622 and sha(support.identity_bytes(before))==BASE_SHA,"exact-baseline622")
    require(lock["inboundCount"]==lock["newCount"]==11 and lock["replacementCount"]==lock["upgradeCount"]==lock["removalCount"]==lock["kernelChanges"]==0,"exact-new-only")
    require(lock["totalRPMBytes"]==2106173 and lock["addedInstalledBytes"]==7284231 and lock["expectedRowsAfter"]==633,"exact-size")
    rows=[tuple(x["identity"]) for x in lock["packages"]]
    require(len(rows)==len(set(rows))==11 and {x[0] for x in rows}==REQ_NAMES,"exact-package-names")
    require(all(len(x)==5 and not any(b[0]==x[0] and b[4]==x[4] for b in before) for x in rows),"new-only-collision")
    require(all(x["action"] in ("dependency","target") and "replaces" not in x for x in lock["packages"]),"no-replace")
    require({tuple(x["identity"]) for x in lock["packages"] if x["action"]=="target"}=={("weston","0","15.0.2","1.fc45","aarch64")},"target")
    out=set(before)|set(rows);require(len(out)==633,"exact-633");return out

def main():
    require(APPROVED_EXACT_COMPOSITOR_INSTALL and os.getuid()==0 and os.uname().machine=="aarch64","reviewed-profile")
    support.WORK=Path("/var/tmp/mpw4-owned-compositor-install")
    support.MOUNT=Path("/run/mpw4-owned-compositor-rpms")
    support.WORK.mkdir(mode=0o700);support.MOUNT.mkdir(mode=0o700);support.guard(1024**3)
    mount=support.MOUNT;fd=SerialSpool(support.WORK/"serial-proof.spool")
    mounted=False;status=1
    def marker(s):support.marker(fd,s)
    def frame(label,data):support.framed(fd,label,data)
    def run(args,seconds=20,limit=support.MAX_OUT):return support.run(args,seconds=seconds,limit=limit)
    try:
        release=Path("/etc/os-release").read_text().splitlines()
        require("ID=fedora" in release and any(x in release for x in ('VERSION_ID="45"',"VERSION_ID=45")),"stock-fedora45")
        require(os.uname().release=="7.2.11-300.fc45.aarch64","stock-kernel")
        c,b=run(["/usr/sbin/getenforce"],5);require(c==0 and b.strip()==b"Enforcing","SELinux")
        c,b=run(["/usr/sbin/blkid","-L","MPW4COMP"],5);dev=b.decode("ascii").strip()
        require(c==0 and re.fullmatch(r"/dev/vd[a-z][0-9]*",dev) and Path(dev).is_block_device(),"owned-device")
        c,b=run(["/usr/sbin/blockdev","--getro",dev],5);require(c==0 and b.strip()==b"1","read-only-device")
        c,b=run(["/usr/bin/mount","-t","iso9660","-o","ro,nosuid,nodev,noexec",dev,str(mount)],10);require(c==0,"payload-mount");mounted=True
        c,b=run(["/usr/bin/findmnt","-n","-o","OPTIONS","--target",str(mount)],5);require(c==0 and {"ro","nosuid","nodev","noexec"}<=set(b.decode().strip().split(",")),"mount-flags")
        path=mount/"lock.json";raw=path.read_bytes();require(len(raw)<32768 and sha(raw)==LOCK_SHA,"lock")
        lock=json.loads(raw)
        key=mount/"fedora45.asc";support.read_exact(key,1672,KEY_SHA)
        files=[mount/f"p{i:03d}.rpm" for i in range(1,12)]
        require({p.name for p in mount.iterdir()}=={"lock.json","fedora45.asc"}|{p.name for p in files},"exact-payload-members")
        for p,row in zip(files,lock["packages"]):support.guard();support.read_exact(p,row["rpmBytes"],row["rpmSHA256"])
        before=support.inventory(622);after_expected=expected(before,lock);frame("COMPOSITOR_BEFORE",support.identity_bytes(before))
        marker("MPW4_COMP_ALL_11_HASHES_AND_STOCK622_OK")
        keys=support.WORK/"keys";keys.mkdir(mode=0o700)
        macros=["--define","_keyring fs","--define","_keyringpath "+str(keys),"--define","_pkgverify_level all"]
        k=["/usr/bin/rpmkeys"]+macros
        c,b=run(k+["--list"]);require(c==0 and not b.strip(),"empty-keyring")
        c,b=run(k+["--checksig",str(files[0])]);frame("COMP_EMPTY_KEY",b);require(c!=0,"untrusted-package-accepted")
        c,b=run(k+["--import",str(key)]);require(c==0,"sole-key-import")
        c,b=run(k+["--list"]);frame("COMP_TRUST_KEY",b);keyrows=b.decode("ascii").splitlines()
        require(c==0 and len(keyrows)==1 and keyrows[0].split()[0].lower()==KEY_FPR,"sole-Fedora45-key")
        c,b=run(k+["--checksig",*map(str,files)],40);frame("COMP_ALL_SIGNATURES",b);require(c==0,"all-signatures");support.parse_sig(b,files)
        rpm=["/usr/bin/rpm"]+macros
        c,b=run(rpm+["--query","--package","--qf","%{NAME}\t%{EPOCHNUM}\t%{VERSION}\t%{RELEASE}\t%{ARCH}\n",*map(str,files)],30,128*1024)
        require(c==0 and support.read_rows(b,11)=={tuple(x["identity"]) for x in lock["packages"]},"exact-rpm-identities");frame("COMP_IDENTITIES",b)
        marker("MPW4_COMP_ALL_11_SIGNATURES_AND_NEVRA_OK")
        # Stock test with all dependency/conflict checks; --install (not
        # --upgrade) ensures only new packages, never replacement.
        c,b=run(rpm+["--install","--test",*map(str,files)],40);frame("COMP_TRANSACTION_TEST",b)
        require(c==0 and support.inventory(622)==before,"test-and-baseline-unchanged")
        marker("MPW4_COMP_TEST_OK_BASELINE_UNCHANGED")
        # Sole conditional mutation: exact signed eleven reviewed RPMs, only
        # this disposable guest. No extras, download, service activation
        # by our script, module load, renderer, graphics or provider.
        support.guard(1024**3)
        c,b=run(rpm+["--install",*map(str,files)],70);frame("COMP_INSTALL_OUTPUT",b);require(c==0,"install")
        after=support.inventory(633);require(after==after_expected,"exact-633-manifest")
        frame("COMPOSITOR_AFTER",support.identity_bytes(after))
        marker("MPW4_COMP_EXACT_11_INSTALLS_NO_UPGRADES_REMOVALS_OK")
        c,b=run(["/usr/bin/rpm","--verify","--noscripts",*sorted(REQ_NAMES)],40);frame("COMP_RPM_VERIFY",b)
        require(c==0 and not b.strip() and support.inventory(633)==after,"installed-file-integrity")
        require(not Path("/sys/module/virtio_gpu").exists(),"unexpected-graphics-module")
        marker("MPW4_COMP_EXACT_633_INTEGRITY_NO_GRAPHICS_OK");status=0
    except (ValueError,OSError,UnicodeError,subprocess.SubprocessError) as exc:
        err=str(exc);marker("MPW4_COMP_REFUSED "+(err if re.fullmatch(r"[a-zA-Z0-9_-]{1,80}",err) else type(exc).__name__))
    finally:
        if mounted:
            c=subprocess.run(["/usr/bin/umount",str(mount)],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=10).returncode
            if c:marker("MPW4_COMP_PAYLOAD_UNMOUNT_REFUSED");status=1
        fd.close()
    subprocess.run(["/usr/sbin/poweroff"],stdin=subprocess.DEVNULL,capture_output=True,timeout=10,check=True)
    return status
if __name__=="__main__":raise SystemExit(main())
