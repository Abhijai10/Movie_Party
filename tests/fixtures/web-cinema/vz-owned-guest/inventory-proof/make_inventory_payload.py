"""Prepare exact public metadata ISO and credential-free inventory seed ONLY.
No raw clone, VM, browser, DNF execution or host mount. Tracked source mode
prints exact input manifest; creation requires separate approved invocation.
"""
import base64,hashlib,json,os,pathlib,stat,struct,subprocess,sys

ROOT=pathlib.Path(__file__).resolve().parent
E=pathlib.Path("/Volumes/T7 Shield/dev-caches/movie-party-m41-master-0b64bc5-0418/b1-independent-scratch-before-w2-acceptance/B1-evening-gates.B7FU8Z/stage-b/requested-sites/20261228-owned-chromium-sol-offline-plan/vz-owned-resource-source")
SMALL=E/"fedora45-browser-small-metadata"
PRIMARY=SMALL/"exact-primary-only"
SMALL_SHA="9767bd9e28795edf7ca5783d06381304e55feba5d03be08993c8fd8394892f8a"
PRIMARY_SHA="0acac7687824c5f602ff25e16132e6af79f656f56ff8c60ba038bd9dcdf2e261"
GUEST_SHA="32a733f85f617337fdd026f13d82dfd12fca46cc391129a3ea45cb7dd569d35d"
PROFILE=b"APPROVED_METADATA_MANIFEST_SHA = None\n"
TARGET="chromium-0:159.0.8154.112-1.fc45.aarch64"
sha=lambda data:hashlib.sha256(data).hexdigest()


def digest(path):
    with path.open("rb") as f:return hashlib.file_digest(f,"sha256").hexdigest()


def source_inputs():
    small=SMALL/"small-provenance-receipt.json";proof=PRIMARY/"primary-streamed-proof-receipt.json"
    assert digest(small)==SMALL_SHA and digest(proof)==PRIMARY_SHA
    a=json.loads(small.read_bytes());b=json.loads(proof.read_bytes())
    assert b["smallProvenanceSHA256"]==SMALL_SHA and b["RPMDownloads"]==b["filelistsDownloads"]==b["guestBoots"]==0
    t=b["exactTarget"]
    assert t["name"]=="chromium" and t["epoch"]=="0" and t["version"]=="159.0.8154.112" and t["release"]=="1.fc45" and t["architecture"]=="aarch64"
    manifest={"schema":1,"smallProvenanceSHA256":SMALL_SHA,"primaryProofSHA256":PRIMARY_SHA,
              "target":TARGET,"targetRPMMetadata":{"sha256":t["rpmSHA256"],"bytes":t["rpmBytes"]},
              "repos":{}}
    files={}
    for repo in ("base","updates"):
        p=pathlib.Path(b["repos"][repo]["primaryPath"])
        rep=SMALL/(repo+"-repomd.xml")
        rm=a["repos"][repo];pr=rm["metadataRows"]["primary"]
        assert p.parent==PRIMARY and p.name==pathlib.PurePosixPath(pr["href"]).name and p.resolve()==p
        assert p.stat().st_size==pr["bytes"] and digest(p)==pr["checksum"]
        assert rep.stat().st_size==rm["repomdSize"] and digest(rep)==rm["primaryHashes"]["sha256"]
        manifest["repos"][repo]={"repomdBytes":rm["repomdSize"],"repomdSHA256":rm["primaryHashes"]["sha256"],
                                "primaryHref":pr["href"],"primaryBytes":pr["bytes"],"primarySHA256":pr["checksum"]}
        files[repo+"-repomd.xml"]=(rep,rm["repomdSize"],rm["primaryHashes"]["sha256"])
        files[repo+"-primary.zst"]=(p,pr["bytes"],pr["checksum"])
    raw=(json.dumps(manifest,sort_keys=True,separators=(",",":"))+"\n").encode("ascii")
    return raw,files


def seed_inputs(manifest_sha):
    src=(ROOT/"guest_inventory_solver.py").read_bytes()
    assert sha(src)==GUEST_SHA and src.count(PROFILE)==1
    script=src.replace(PROFILE,("APPROVED_METADATA_MANIFEST_SHA = "+json.dumps(manifest_sha)+"\n").encode())
    obj={"hostname":"mp-w4-owned","manage_etc_hosts":False,"preserve_hostname":False,
         "disable_root":True,"ssh_pwauth":False,"ssh_deletekeys":False,"ssh_genkeytypes":[],"users":[],
         "package_update":False,"package_upgrade":False,"package_reboot_if_required":False,"packages":[],
         "network":{"config":"disabled"},
         "write_files":[{"path":"/usr/local/libexec/mpw4-owned-inventory.py","owner":"root:root",
                         "permissions":"0644","encoding":"b64","content":base64.b64encode(script).decode("ascii")}],
         "runcmd":[["/usr/bin/python3","/usr/local/libexec/mpw4-owned-inventory.py"]],
         "power_state":{"mode":"poweroff","delay":"now","timeout":30,"condition":True}}
    return {"user-data":("#cloud-config\n"+json.dumps(obj,sort_keys=True,indent=2)+"\n").encode("ascii"),
            "meta-data":b"instance-id: iid-mpw4-owned-fedora45-inventory-02\nlocal-hostname: mp-w4-owned\n",
            "network-config":b"version: 2\nethernets: {}\n"}


def verify_iso(path,volume,expected,cap):
    """Direct bounded Joliet verification; stream file extents, no mount."""
    s=path.lstat()
    assert stat.S_ISREG(s.st_mode) and s.st_nlink==1 and 32768<s.st_size<=cap and s.st_size%2048==0
    fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW)
    try:
        assert os.fstat(fd).st_ino==s.st_ino
        primary=0;desc=[];end=False
        for sector in range(16,32):
            b=os.pread(fd,2048,sector*2048);assert len(b)==2048 and b[1:6]==b"CD001"
            if b[0]==255:end=True;break
            if b[0]==1:
                primary+=1;assert b[40:72].decode("ascii").rstrip("\x00 ")==volume
            if b[0]==2 and b[88:91] in (b"%/@",b"%/C",b"%/E"):desc.append(b)
        assert primary==1 and end and len(desc)==1
        b=desc[0];assert b[40:72].decode("utf-16be").rstrip("\x00 ")==volume
        def extent(r):
            a=struct.unpack_from("<I",r,2)[0];ab=struct.unpack_from(">I",r,6)[0]
            n=struct.unpack_from("<I",r,10)[0];nb=struct.unpack_from(">I",r,14)[0]
            assert a==ab and n==nb and a*2048+n<=s.st_size
            return a*2048,n
        off,n=extent(b[156:190]);assert 0<n<=65536
        folder=os.pread(fd,n,off);pos=0;seen={}
        while pos<len(folder):
            count=folder[pos]
            if count==0:pos=((pos//2048)+1)*2048;continue
            assert 34<=count and pos+count<=len(folder)
            r=folder[pos:pos+count];assert 33+r[32]<=len(r);ident=r[33:33+r[32]]
            if ident not in (b"\x00",b"\x01"):
                assert not r[25]&2
                name=ident.decode("utf-16be").removesuffix(";1")
                assert name in expected and name not in seen
                a,sz=extent(r);want_len,want_sha=expected[name];assert sz==want_len
                h=hashlib.sha256();off=0
                while off<sz:
                    data=os.pread(fd,min(1024**2,sz-off),a+off);assert data;h.update(data);off+=len(data)
                assert h.hexdigest()==want_sha
                seen[name]={"bytes":sz,"sha256":want_sha}
            pos+=count
        assert set(seen)==set(expected) and os.fstat(fd).st_ino==s.st_ino
    finally:os.close(fd)
    return {"bytes":s.st_size,"sha256":digest(path),"volume":volume,"exactFiles":seen,"mounted":False}


def exclusive_copy(source,dest,size,wanted):
    assert source.stat().st_size==size and digest(source)==wanted
    with source.open("rb") as src,dest.open("xb") as out:
        while data:=src.read(1024**2):out.write(data)
        out.flush();os.fsync(out.fileno())
    assert dest.stat().st_size==size and digest(dest)==wanted


def make_iso(source,final,volume,expected,cap):
    iso=final.with_suffix(".iso")
    assert not iso.exists() and not final.exists()
    subprocess.run(["/usr/bin/hdiutil","makehybrid","-iso","-joliet","-iso-volume-name",volume,
                    "-joliet-volume-name",volume,"-o",str(iso),str(source)],check=True,timeout=60)
    out=verify_iso(iso,volume,expected,cap)
    iso.rename(final);final.chmod(0o400)
    return {**out,"inode":final.stat().st_ino,"mode":"0400","path":str(final)}


def prepare(new_dir):
    p=pathlib.Path(new_dir)
    assert p.is_absolute() and str(p).startswith(str(E)+"/owned-inventory-artifacts-") and p.parent==E and p.parent.resolve()==p.parent and not p.exists()
    p.mkdir(mode=0o700);md=p/"metadata-input";sd=p/"seed-input";md.mkdir(mode=0o700);sd.mkdir(mode=0o700)
    manifest,files=source_inputs();msha=sha(manifest)
    expected={"manifest.json":(len(manifest),msha)}
    (md/"manifest.json").write_bytes(manifest)
    for name,(src,n,h) in files.items():
        exclusive_copy(src,md/name,n,h);expected[name]=(n,h)
    seed=seed_inputs(msha)
    for name,data in seed.items():(sd/name).write_bytes(data)
    se={k:(len(v),sha(v)) for k,v in seed.items()}
    meta=make_iso(md,p/"owned-rpm-metadata.img","MPW4META",expected,32*1024**2)
    cidata=make_iso(sd,p/"owned-inventory-cidata.img","CIDATA",se,16*1024**2)
    for name,(src,n,h) in files.items():assert src.stat().st_size==n and digest(src)==h
    result={"schema":1,"manifestSHA256":msha,"metadata":meta,"seed":cidata,"target":TARGET,
            "actualRPMFiles":0,"hostMounts":0,"cloneCreated":False,"helperBuilt":False,"guestBooted":False}
    out=p/"artifact-only-receipt.json";out.write_text(json.dumps(result,sort_keys=True,indent=2)+"\n")
    return {**result,"receiptSHA256":digest(out)}


if __name__=="__main__":
    if sys.argv[1:]==["--source-only"]:
        manifest,files=source_inputs();seed=seed_inputs(sha(manifest))
        print(json.dumps({"manifestSHA256":sha(manifest),"metadataInputs":{k:{"bytes":v[1],"sha256":v[2]} for k,v in files.items()},
                          "seedInputs":{k:sha(v) for k,v in seed.items()},"created":False},sort_keys=True))
    elif len(sys.argv)==3 and sys.argv[1]=="--reviewed-artifacts-only":
        print(json.dumps(prepare(sys.argv[2]),sort_keys=True))
    else:raise SystemExit("REFUSED: source-only or separately reviewed artifact preparation")
