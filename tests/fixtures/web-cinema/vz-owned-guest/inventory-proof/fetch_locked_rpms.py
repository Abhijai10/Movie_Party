"""Download only the independently reviewed exact owned offline Fedora closure.
No RPM execution, host install, guest or provider. No unsigned substitution.
"""
import concurrent.futures,hashlib,json,os,re,stat,subprocess,sys,time
from pathlib import Path
from lock_solver_closure import BASES,require,sha
LOCK="872c535c19af9629f2b9df2f057200ee8983e7f849a5b83d35a69b9af07909f5"
MAX_TOTAL=285354811
def guard():
    def free(p):
        x=os.statvfs(p);return x.f_bavail*x.f_frsize
    m=re.search(r"\b(\d+)%;",subprocess.check_output(["/usr/bin/pmset","-g","batt"],text=True))
    require(m and int(m[1])>15 and free("/System/Volumes/Data")>15*2**30 and free("/Volumes/T7 Shield")>=18*2**30,"resource guard")
def run_one(row,dest,deadline):
    guard()
    href=row["rpmHref"];url=row["rpmURL"];name=href.split("/")[-1]
    require(re.fullmatch(r"[A-Za-z0-9_.+~^%-]+\.rpm",name) is not None and ".." not in name and url==BASES[row["repo"]]+href,"fixed RPM URL")
    path=dest/name;part=dest/(name+".part");require(not path.exists() and not part.exists(),"unique RPM file")
    seconds=min(150,int(deadline-time.monotonic()))
    require(seconds>=5,"deadline")
    # No user curl config, proxies from tool environment or redirects.
    env={"PATH":"/usr/bin:/bin","HOME":str(dest),"LANG":"C","LC_ALL":"C"}
    cmd=["/usr/bin/curl","-q","--proto","=https","--tlsv1.2","--connect-timeout","20","--max-time",str(seconds),
         "--silent","--show-error","--fail","--max-redirs","0","--max-filesize",str(row["rpmBytes"]),
         "--header","Accept-Encoding: identity","--output",str(part),"--write-out","%{http_code}\n%{size_download}\n",url]
    p=subprocess.run(cmd,stdin=subprocess.DEVNULL,capture_output=True,text=True,env=env,timeout=seconds+3)
    if p.returncode or p.stdout.splitlines()!=["200",str(row["rpmBytes"])]:
        raise ValueError("fixed HTTPS fetch refused: "+name+" exit="+str(p.returncode))
    require(part.stat().st_size==row["rpmBytes"] and sha(part)==row["rpmSHA256"],"RPM bytes/hash "+name)
    part.chmod(0o400);part.rename(path)
    return {"name":name,"bytes":row["rpmBytes"],"sha256":row["rpmSHA256"],"url":url,"signatureVerified":False}
def main():
    require(len(sys.argv) in (3,4),"usage: exact reviewed lock and owned T7 destination")
    resume=len(sys.argv)==4
    require(not resume or sys.argv[3]=="--adopt-three-exact-partials","resume scope")
    lock=Path(sys.argv[1]);dest=Path(sys.argv[2]);require(sha(lock)==LOCK,"lock identity")
    x=json.loads(lock.read_bytes());rows=x["packages"]
    require(len(rows)==185 and sum(y["rpmBytes"] for y in rows)==MAX_TOTAL and not x["closureAccepted"],"scope")
    require(dest.is_absolute() and dest.parent.resolve()==dest.parent and str(dest).startswith("/Volumes/T7 Shield/") and dest.parent.is_dir(),"T7 destination")
    guard()
    result=[];failure=None
    if resume:
        require(dest.resolve()==dest and stat.S_IMODE(dest.lstat().st_mode)==0o700 and dest.lstat().st_uid==os.getuid(),"resume owned destination")
        allowed={"abseil-cpp-20260526.0-3.fc45.aarch64.rpm.part","adwaita-cursor-theme-51.0-1.fc45.noarch.rpm.part","adwaita-icon-theme-51.0-1.fc45.noarch.rpm.part"}
        require({p.name for p in dest.iterdir()}==allowed,"exact resume files")
        indexed={row["rpmHref"].split("/")[-1]+".part":row for row in rows}
        for name in sorted(allowed):
            row=indexed[name];p=dest/name
            require(p.stat().st_size==row["rpmBytes"] and sha(p)==row["rpmSHA256"],"partial bytes/hash")
        for name in sorted(allowed):
            row=indexed[name];p=dest/name;final=dest/name.removesuffix(".part")
            require(not final.exists(),"resume destination")
            p.chmod(0o400);p.rename(final)
            result.append({"name":final.name,"bytes":row["rpmBytes"],"sha256":row["rpmSHA256"],"url":row["rpmURL"],"signatureVerified":False})
        rows=[row for row in rows if row["rpmHref"].split("/")[-1]+".part" not in allowed]
        print("ADOPTED_THREE_VERIFIED_EXACT_RPMS",flush=True)
    else:
        dest.mkdir(mode=0o700)
    deadline=time.monotonic()+900
    # Only submit at most 3 active fetches; stop adding on any refusal.
    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        it=iter(rows);pending={pool.submit(run_one,row,dest,deadline) for row in (next(it) for _ in range(3))}
        while pending:
            done,pending=concurrent.futures.wait(pending,return_when=concurrent.futures.FIRST_COMPLETED)
            for future in done:
                try:
                    row=future.result();result.append(row)
                    if len(result)%25==0: print("EXACT_RPMS_FETCHED",len(result),flush=True)
                except Exception as exc:
                    failure=str(exc)
            if failure is None:
                for _ in done:
                    row=next(it,None)
                    if row is not None:pending.add(pool.submit(run_one,row,dest,deadline))
    if failure:
        print("RPM_FETCH_STOPPED",len(result),failure,flush=True)
        raise SystemExit(3)
    require(len(result)==185 and sum(y["bytes"] for y in result)==MAX_TOTAL,"download scope")
    require({p.name for p in dest.iterdir()}=={r["name"] for r in result},"exact final membership")
    for row in result:
        p=dest/row["name"];require(p.stat().st_size==row["bytes"] and sha(p)==row["sha256"] and stat.S_IMODE(p.stat().st_mode)==0o400,"readback")
    out=dest/"exact-rpm-fetch-receipt.json"
    receipt={"schema":1,"lockSHA256":LOCK,"exactFiles":185,"totalBytes":MAX_TOTAL,"RPMIndividualSignaturesVerified":False,
             "hostInstalled":False,"guestBooted":False,"packages":sorted(result,key=lambda y:y["name"])}
    with out.open("x") as f:json.dump(receipt,f,sort_keys=True,indent=2);f.write("\n");f.flush();os.fsync(f.fileno())
    print("EXACT_RPM_FETCH_HASH_ONLY",185,MAX_TOTAL,sha(out),flush=True)
if __name__=="__main__":main()
