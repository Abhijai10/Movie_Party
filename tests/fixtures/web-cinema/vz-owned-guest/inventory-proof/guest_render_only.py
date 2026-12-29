"""Exact already-installed stock guest renderer-only prerequisite.
No package installation, guest/user credentials, provider or external site.
"""
import os,subprocess
from pathlib import Path
import guest_signed_closure as support
from fresh_serial_evidence import SerialSpool

APPROVED_RENDER_ONLY = False
EXPECTED_PACKAGE_NAMES = None
EXPECTED_INVENTORY_SHA="446d77b9e07d393ae015813f43b71e51c88e9a14869e7f8c0f3a0a26664996e5"
def main():
    support.require(APPROVED_RENDER_ONLY and os.getuid()==0 and os.uname().machine=="aarch64","render-only-profile")
    support.WORK=Path("/var/tmp/mpw4-owned-render-check")
    support.WORK.mkdir(mode=0o700);support.guard()
    support.require(EXPECTED_PACKAGE_NAMES is not None and len(EXPECTED_PACKAGE_NAMES)==len(set(EXPECTED_PACKAGE_NAMES))==185,"exact-package-selection")
    fd=SerialSpool(support.WORK/"serial-proof.spool");status=1
    try:
        c,b=support.run(["/usr/sbin/getenforce"],seconds=5);support.require(c==0 and b.strip()==b"Enforcing","stock-selinux")
        before=support.inventory(622);raw=support.identity_bytes(before)
        support.require(support.sha(raw)==EXPECTED_INVENTORY_SHA,"exact-installed-identities")
        support.framed(fd,"RENDER_ONLY_RPM_INVENTORY",raw)
        # No verification scripts; dependency/file/digest/ownership/mode
        # verification remains enabled. No installation/repair/change.
        c,b=support.run(["/usr/bin/rpm","--verify","--noscripts",*EXPECTED_PACKAGE_NAMES],seconds=120)
        support.framed(fd,"RENDER_ONLY_RPM_VERIFY",b)
        support.marker(fd,"MPW4_RENDER_ONLY_RPM_VERIFY_EXIT="+str(c))
        support.require(c==0 and not b.strip(),"installed-closure-integrity")
        support.marker(fd,"MPW4_RENDER_ONLY_EXACT_622_INTEGRITY_OK")
        support.renderer_proof(fd)
        after=support.inventory(622);support.require(after==before,"renderer-mutated-RPM-state")
        support.marker(fd,"MPW4_RENDER_ONLY_INVENTORY_UNCHANGED")
        status=0
    except (ValueError,OSError,UnicodeError,subprocess.SubprocessError) as exc:
        # Spool remains exact even if the serial transport refuses a write.
        detail=type(exc).__name__+":"+str(exc)[:400]
        try:support.framed(fd,"RENDER_ONLY_REFUSAL",detail.encode("utf-8"))
        except (ValueError,OSError):pass
    finally:fd.close()
    subprocess.run(["/usr/sbin/poweroff"],stdin=subprocess.DEVNULL,capture_output=True,timeout=10,check=True)
    return status
if __name__=="__main__":raise SystemExit(main())
