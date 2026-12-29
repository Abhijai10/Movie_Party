"""One exact partial HTTPS Range recovery, then continue same fixed lock.
Only admitted after actual prior bounded run has exited. Preserve failed evidence.
"""
import concurrent.futures,hashlib,json,os,re,stat,subprocess,sys,time
from pathlib import Path
from lock_solver_closure import require,sha
from fetch_locked_rpms import LOCK,MAX_TOTAL,guard,run_one

PARTIAL="chromium-159.0.8154.112-1.fc45.aarch64.rpm.part"
PARTIAL_BYTES=90815838
TARGET_BYTES=133492081
TARGET_SHA="86293ad7189c200588ba3f0cfe86b0ea28adc45015c81c20e95e333daab978d5"
def inventory(dest,index):
    result=[];partial=None
    for p in dest.iterdir():
        if p.name==PARTIAL:
            require(partial is None and p.stat().st_size==PARTIAL_BYTES,"partial size")
            partial={"name":p.name,"bytes":PARTIAL_BYTES,"sha256":sha(p),"inode":p.stat().st_ino};continue
        require(p.name in index and not p.name.endswith(".part"),"unexpected prior file")
        r=index[p.name];require(p.stat().st_size==r["rpmBytes"] and sha(p)==r["rpmSHA256"] and stat.S_IMODE(p.stat().st_mode)==0o400,"prior RPM identity")
        result.append({"name":p.name,"bytes":r["rpmBytes"],"sha256":r["rpmSHA256"],"url":r["rpmURL"],"signatureVerified":False})
    require(len(result)==45 and sum(y["bytes"] for y in result)==48695275 and partial is not None,"exact prior state")
    return result,partial
def main():
    require(len(sys.argv)==3,"exact lock and owned prior dest")
    lock,dest=map(Path,sys.argv[1:]);require(sha(lock)==LOCK,"lock")
    x=json.loads(lock.read_bytes());rows=x["packages"];index={y["rpmHref"].split("/")[-1]:y for y in rows}
    require(len(index)==185 and sum(y["rpmBytes"] for y in rows)==MAX_TOTAL,"lock identities")
    require(dest.resolve()==dest and dest.is_dir() and stat.S_IMODE(dest.lstat().st_mode)==0o700 and dest.lstat().st_uid==os.getuid(),"owned destination")
    guard();result,partial=inventory(dest,index)
    print("EXACT_45_PRIOR_RPMS_AND_PARTIAL", json.dumps(partial),flush=True)
    p=dest/PARTIAL;final=dest/PARTIAL.removesuffix(".part");tail=dest/"owned-exact-chromium-range.tail";header=dest/"owned-exact-chromium-range.headers"
    require(not final.exists() and not tail.exists() and not header.exists(),"one-shot recovery")
    r=index[final.name];require(r["rpmBytes"]==TARGET_BYTES and r["rpmSHA256"]==TARGET_SHA,"exact Chromium target")
    env={"PATH":"/usr/bin:/bin","HOME":str(dest),"LANG":"C","LC_ALL":"C"}
    n=TARGET_BYTES-PARTIAL_BYTES
    cmd=["/usr/bin/curl","-q","--proto","=https","--tlsv1.2","--connect-timeout","20","--max-time","240","--silent","--show-error","--fail","--max-redirs","0",
         "--range",f"{PARTIAL_BYTES}-{TARGET_BYTES-1}","--max-filesize",str(n),"--header","Accept-Encoding: identity",
         "--dump-header",str(header),"--output",str(tail),"--write-out","%{http_code}\n%{size_download}\n",r["rpmURL"]]
    z=subprocess.run(cmd,stdin=subprocess.DEVNULL,capture_output=True,text=True,env=env,timeout=245)
    require(z.returncode==0 and z.stdout.splitlines()==["206",str(n)] and tail.stat().st_size==n,"range refused")
    h=header.read_bytes();require(len(h)<=16384,"response header cap")
    lines=h.decode("iso-8859-1").splitlines()
    require(sum(bool(re.fullmatch(r"HTTP/\S+ 206(?: .*)?",l)) for l in lines)==1 and
            [l.lower() for l in lines if l.lower().startswith("content-range:")]==[f"content-range: bytes {PARTIAL_BYTES}-{TARGET_BYTES-1}/{TARGET_BYTES}"],"range identity")
    require(p.stat().st_ino==partial["inode"] and sha(p)==partial["sha256"] and p.stat().st_size==PARTIAL_BYTES,"prior partial changed")
    # Stream both exact owned pieces into a new exclusive complete file;
    # hash before adoption. Original partial/tail retained until receipt.
    full=dest/"owned-exact-chromium-range-combined.part"
    d=hashlib.sha256();count=0
    with full.open("xb") as f:
        for src in (p,tail):
            with src.open("rb") as g:
                while b:=g.read(1024*1024):count+=len(b);require(count<=TARGET_BYTES,"combine size");d.update(b);f.write(b)
        f.flush();os.fsync(f.fileno())
    require(count==TARGET_BYTES and d.hexdigest()==TARGET_SHA and sha(full)==TARGET_SHA,"complete Chromium SHA")
    full.chmod(0o400);full.rename(final)
    result.append({"name":final.name,"bytes":r["rpmBytes"],"sha256":r["rpmSHA256"],"url":r["rpmURL"],"signatureVerified":False})
    print("EXACT_CHROMIUM_RANGE_COMPLETE",n,TARGET_SHA,flush=True)
    # Additional range snapshot is evidence, not an input; retain it and
    # exact earlier partial until separately approved attributable cleanup.
    evidenceNames={p.name,tail.name,header.name}
    rows=[row for row in rows if row["rpmHref"].split("/")[-1] not in {y["name"] for y in result}]
    require(len(rows)==139,"remaining exact rows")
    deadline=time.monotonic()+900;failure=None
    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        it=iter(rows);pending={pool.submit(run_one,row,dest,deadline) for row in (next(it) for _ in range(3))}
        while pending:
            done,pending=concurrent.futures.wait(pending,return_when=concurrent.futures.FIRST_COMPLETED)
            for future in done:
                try:
                    row=future.result();result.append(row)
                    if len(result)%25==0:print("EXACT_RPMS_FETCHED",len(result),flush=True)
                except Exception as exc:failure=str(exc)
            if failure is None:
                for _ in done:
                    row=next(it,None)
                    if row is not None:pending.add(pool.submit(run_one,row,dest,deadline))
    if failure:print("RPM_FETCH_STOPPED",len(result),failure,flush=True);raise SystemExit(3)
    require(len(result)==185 and sum(y["bytes"] for y in result)==MAX_TOTAL,"download scope")
    require({p.name for p in dest.iterdir()}=={r["name"] for r in result}|evidenceNames,"exact final membership")
    for row in result:
        f=dest/row["name"];require(f.stat().st_size==row["bytes"] and sha(f)==row["sha256"] and stat.S_IMODE(f.stat().st_mode)==0o400,"readback")
    evidence=[{"name":n,"bytes":(dest/n).stat().st_size,"sha256":sha(dest/n)} for n in sorted(evidenceNames)]
    out=dest/"exact-rpm-fetch-receipt.json"
    receipt={"schema":1,"lockSHA256":LOCK,"exactFiles":185,"totalBytes":MAX_TOTAL,"RPMIndividualSignaturesVerified":False,
             "hostInstalled":False,"guestBooted":False,"packages":sorted(result,key=lambda y:y["name"]),
             "rangeRecoveryEvidence":evidence,"rangeRecoveryBytes":n if isinstance(n,int) else TARGET_BYTES-PARTIAL_BYTES}
    with out.open("x") as f:json.dump(receipt,f,sort_keys=True,indent=2);f.write("\n");f.flush();os.fsync(f.fileno())
    print("EXACT_RPM_FETCH_HASH_ONLY",185,MAX_TOTAL,sha(out),flush=True)
if __name__=="__main__":main()
