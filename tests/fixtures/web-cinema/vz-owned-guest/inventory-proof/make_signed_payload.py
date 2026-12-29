"""Exact hash-verified RPM payload ISO and credential-free seed.
Pure artifact preparation. No VM, RPM execution, host mount or install.
"""
import base64,ctypes,hashlib,json,os,re,stat,sys
from pathlib import Path
from make_inventory_payload import make_iso
from lock_solver_closure import sha,require
SOURCE=Path(__file__).resolve().parent
RENDER=SOURCE.parent/"renderer-proof"
LOCK_SHA="872c535c19af9629f2b9df2f057200ee8983e7f849a5b83d35a69b9af07909f5"
FETCH_SHA="ff83a7dd0a28df9c450c1a4626d9313ec695a18038198f6bacdd7268eb80ff16"
KEY_SHA="846912c73a910dab32da8ef0c0d68cb89d11ff514f598d2d1dd96d04d58b2425"
GUEST_SHA="09220e4e80fc9032fddce1b426e8df375092a16fc5e2777ade994145aa973603"
RENDER_SHA="6769e549e0463c0ed323b8479de5fda14e983460902571fda6d83ee052b593e1"
def h(b):return hashlib.sha256(b).hexdigest()
def clone(source,dest,n,wanted):
    require(source.stat().st_size==n and sha(source)==wanted and not dest.exists(),"COW source hash")
    fn=ctypes.CDLL(None,use_errno=True).clonefile;fn.argtypes=[ctypes.c_char_p,ctypes.c_char_p,ctypes.c_int];fn.restype=ctypes.c_int
    require(fn(os.fsencode(source),os.fsencode(dest),0)==0,"APFS-clonefile-no-fallback")
    require(dest.stat().st_size==n and sha(dest)==wanted and dest.stat().st_ino!=source.stat().st_ino,"COW result")
    dest.chmod(0o400)
def seed():
    files=[]
    a=(SOURCE/"guest_signed_closure.py").read_bytes();b=(RENDER/"guest_owned_renderer.py").read_bytes();c=(RENDER/"owned_render_evidence.py").read_bytes()
    require(h(a)==GUEST_SHA and h(b)==RENDER_SHA,"exact guest source")
    sources={"guestSignedClosure":h(a),"guestRenderer":h(b),"rendererEvidence":h(c)}
    for key in (b"APPROVED_SIGNED_CLOSURE",b"APPROVED_EXACT_INSTALL",b"APPROVED_EXACT_RENDER"):
        old=key+b" = False\n";require(a.count(old)==1,"disabled profile");a=a.replace(old,key+b" = True\n")
    old=b"APPROVED_OWNED_RENDER = False\n";require(b.count(old)==1,"disabled renderer");b=b.replace(old,b"APPROVED_OWNED_RENDER = True\n")
    spool=(SOURCE/"fresh_serial_evidence.py").read_bytes()
    require(h(spool)=="810eadc65362a7e38cf01feb0fc53a9a1963c4a79af78895fba751543da305be","exact serial source")
    sources["serialSpool"]=h(spool)
    for name,data in (("mpw4-owned-signed-closure.py",a),("mpw4-owned-renderer.py",b),("owned_render_evidence.py",c),("fresh_serial_evidence.py",spool)):
        files.append({"path":"/usr/local/libexec/"+name,"owner":"root:root","permissions":"0644","encoding":"b64","content":base64.b64encode(data).decode("ascii")})
    obj={"hostname":"mp-w4-owned","manage_etc_hosts":False,"preserve_hostname":False,"disable_root":True,"ssh_pwauth":False,
         "ssh_deletekeys":False,"ssh_genkeytypes":[],"users":[],"package_update":False,"package_upgrade":False,
         "package_reboot_if_required":False,"packages":[],"network":{"config":"disabled"},"write_files":files,
         "runcmd":[["/usr/bin/python3","/usr/local/libexec/mpw4-owned-signed-closure.py"]],
         "power_state":{"mode":"poweroff","delay":"now","timeout":30,"condition":True}}
    seed={"user-data":("#cloud-config\n"+json.dumps(obj,sort_keys=True,indent=2)+"\n").encode("ascii"),
          "meta-data":b"instance-id: iid-mpw4-owned-fedora45-signed-render-03\nlocal-hostname: mp-w4-owned\n",
          "network-config":b"version: 2\nethernets: {}\n"}
    return seed,sources,{"approvedGuest":h(a),"approvedRenderer":h(b),"rendererEvidence":h(c)}
def main():
    require(len(sys.argv)==4 and sys.flags.optimize==0,"usage: exact lock, exact fetch receipt, absent artifact directory")
    lock,receipt,dest=map(Path,sys.argv[1:]);require(sha(lock)==LOCK_SHA and sha(receipt)==FETCH_SHA,"exact lock/fetch")
    x=json.loads(lock.read_bytes());f=json.loads(receipt.read_bytes())
    require(f["lockSHA256"]==LOCK_SHA and f["exactFiles"]==185 and f["totalBytes"]==285354811 and not f["RPMIndividualSignaturesVerified"],"fetch receipt")
    key=lock.parent/"RPM-GPG-KEY-fedora-45-exact";require(key.stat().st_size==1672 and sha(key)==KEY_SHA,"exact key")
    require(dest.parent==lock.parent and dest.parent.resolve()==dest.parent and dest.name.startswith("owned-signed-payload-") and not dest.exists(),"owned destination")
    dest.mkdir(mode=0o700);payload=dest/"rpm-input";sd=dest/"seed-input";payload.mkdir(mode=0o700);sd.mkdir(mode=0o700)
    index={y["name"]:y for y in f["packages"]}
    require(len(index)==185 and len(x["packages"])==185,"exact counts")
    expected={"lock.json":(lock.stat().st_size,LOCK_SHA),"fedora45.asc":(1672,KEY_SHA)}
    clone(lock,payload/"lock.json",*expected["lock.json"]);clone(key,payload/"fedora45.asc",*expected["fedora45.asc"])
    for i,row in enumerate(x["packages"],1):
        original=row["rpmHref"].split("/")[-1];y=index[original]
        require(y["bytes"]==row["rpmBytes"] and y["sha256"]==row["rpmSHA256"] and not y["signatureVerified"],"artifact metadata")
        name=f"p{i:03d}.rpm";expected[name]=(y["bytes"],y["sha256"])
        clone(receipt.parent/original,payload/name,*expected[name])
    raw,sources,derivative=seed()
    for name,data in raw.items():(sd/name).write_bytes(data)
    seed_expected={k:(len(v),h(v)) for k,v in raw.items()}
    rpm=make_iso(payload,dest/"owned-rpm-payload.img","MPW4RPM",expected,320*1024**2)
    cidata=make_iso(sd,dest/"owned-signed-cidata.img","CIDATA",seed_expected,16*1024**2)
    result={"schema":1,"lockSHA256":LOCK_SHA,"fetchReceiptSHA256":FETCH_SHA,"publicKeySHA256":KEY_SHA,
            "artifactCount":185,"rpmBytes":285354811,"nativeCOW":True,"noFullCopyFallback":True,"payload":rpm,"seed":cidata,
            "sourceHashes":sources,"derivedSourceHashes":derivative,"RPMIndividualSignaturesVerified":False,"guestBooted":False,"hostInstall":False,"hostMounts":0}
    out=dest/"artifact-receipt.json"
    with out.open("x") as q:json.dump(result,q,sort_keys=True,indent=2);q.write("\n");q.flush();os.fsync(q.fileno())
    print(json.dumps({k:v for k,v in result.items() if k not in ("payload","seed")}),{"payloadBytes":rpm["bytes"],"payloadSHA256":rpm["sha256"],"seedBytes":cidata["bytes"],"seedSHA256":cidata["sha256"],"receiptSHA256":sha(out)},flush=True)
if __name__=="__main__":main()
