"""Disabled exact W4 no-NIC developer renderer of admitted owned vsock bytes.
No new RPM install, external provider, guest credentials or native app.
"""
import json, os, pwd, stat, subprocess
from pathlib import Path
import guest_signed_closure as support
from fresh_serial_evidence import SerialSpool
from guest_owned_origin import DOCUMENT, ASSET, asset_valid, sha
from owned_render_evidence import owned_png

APPROVED_ORIGIN_RENDER_ONLY = False
EXPECTED_INVENTORY_SHA='446d77b9e07d393ae015813f43b71e51c88e9a14869e7f8c0f3a0a26664996e5'
ROOT=Path('/var/tmp/mpw4-owned-render')

def own_file(path,uid,cap):
    st=path.lstat();support.require(stat.S_ISREG(st.st_mode) and st.st_uid==uid and st.st_nlink==1 and st.st_size<=cap,'origin-output-identity')
    with os.fdopen(os.open(path,os.O_RDONLY|os.O_NOFOLLOW),'rb') as f:
        opened=os.fstat(f.fileno());support.require(opened.st_dev==st.st_dev and opened.st_ino==st.st_ino and opened.st_size==st.st_size,'origin-output-open')
        raw=f.read(cap+1)
    support.require(len(raw)==st.st_size,'origin-output-length');return raw

def main():
    support.require(APPROVED_ORIGIN_RENDER_ONLY and os.getuid()==0 and os.uname().machine=='aarch64','origin-render-only-profile')
    support.WORK=Path('/var/tmp/mpw4-owned-origin-check');support.WORK.mkdir(mode=0o700);support.guard()
    fd=SerialSpool(support.WORK/'serial-proof.spool');status=1
    try:
        c,b=support.run(['/usr/sbin/getenforce'],seconds=5);support.require(c==0 and b.strip()==b'Enforcing','stock-selinux')
        before=support.inventory(622);raw=support.identity_bytes(before);support.require(support.sha(raw)==EXPECTED_INVENTORY_SHA,'exact-installed-identities')
        support.framed(fd,'ORIGIN_RENDER_RPM_INVENTORY',raw)
        # The exact COW baseline already passed independent full185 integrity
        # in the prior receipt. Recheck actual stock Chromium RPM identities,
        # files and sandbox through the existing root observer before rendering.
        support.renderer_proof(fd)
        uid=pwd.getpwnam('mpfixture').pw_uid
        doc=own_file(ROOT/'owned.html',uid,4096);asset=own_file(ROOT/'owned.png',uid,16384)
        support.require(doc==DOCUMENT and asset==ASSET,'origin-received-file-digest')
        expected={'documentSHA256':sha(doc),'assetSHA256':sha(asset),'asset':asset_valid(asset),'emptyEOFDenials':6,'exactAccepted':2,'providerRuns':0}
        receipt=json.loads(own_file(ROOT/'owned-origin-evidence.json',uid,4096));support.require(set(receipt)==set(expected)|{'browserDecoded','assetPixelCounts'} and all(receipt[k]==v for k,v in expected.items()),'origin-receive-evidence')
        support.require(receipt['browserDecoded']=={'complete':True,'width':16,'height':16,'src':(ROOT/'owned.png').as_uri()},'origin-decode-evidence')
        png=owned_png(own_file(ROOT/'owned-render.png',uid,2*1024*1024),require_asset=True)
        counts={k:png[k] for k in ('ownedAssetBrightPixels','ownedAssetDarkPixels')};support.require(receipt['assetPixelCounts']==counts,'origin-independent-image-pixels')
        support.framed(fd,'OWNED_ORIGIN_RENDER_INDEPENDENT',json.dumps({**receipt,'independentScreenshotSHA256':png['sha256'],'independentAssetPixelCounts':counts},sort_keys=True).encode())
        support.require(support.inventory(622)==before,'origin-render-inventory-changed');support.marker(fd,'MPW4_OWNED_ORIGIN_RENDER_INVENTORY_UNCHANGED');status=0
    except (ValueError,OSError,UnicodeError,subprocess.SubprocessError) as exc:
        try:support.framed(fd,'ORIGIN_RENDER_REFUSAL',(type(exc).__name__+':'+str(exc)[:400]).encode())
        except (ValueError,OSError):pass
    finally:fd.close()
    subprocess.run(['/usr/sbin/poweroff'],stdin=subprocess.DEVNULL,capture_output=True,timeout=10,check=True)
    return status
if __name__=='__main__':raise SystemExit(main())
