"""Developer-only no-NIC exact RPM trust and stock transaction proof.
No product/provider. Tracked install false; separate reviewed derivative only.
"""
import base64,hashlib,json,os,pwd,re,selectors,signal,stat,subprocess,time
from pathlib import Path

APPROVED_SIGNED_CLOSURE = False
APPROVED_EXACT_INSTALL = False
APPROVED_EXACT_RENDER = False
LOCK_SHA="872c535c19af9629f2b9df2f057200ee8983e7f849a5b83d35a69b9af07909f5"
BEFORE_SHA="bd6e2c6f43dfd98a4e80908f14002654dfef3f5c0364d780f9a3583062dd0af0"
KEY_SHA="846912c73a910dab32da8ef0c0d68cb89d11ff514f598d2d1dd96d04d58b2425"
KEY_FPR="4f50a6114cd5c6976a7f1179655a4b02f577861e"
WORK=Path("/var/tmp/mpw4-owned-rpm-trust")
MOUNT=Path("/run/mpw4-owned-rpm-payload")
MAX_OUT=192*1024
def require(ok,why):
    if not ok:raise ValueError(why)
def sha(b):return hashlib.sha256(b).hexdigest()
def guard(min_bytes=512*1024**2):
    v=os.statvfs(WORK);require(v.f_bavail*v.f_frsize>=min_bytes,"guest-free-space")
    require({x.name for x in Path("/sys/class/net").iterdir()}=={"lo"},"unexpected-nic")
def identity_bytes(rows):
    return ("\n".join("\t".join(v) for v in sorted(rows))+"\n").encode("ascii")
def read_rows(raw,n):
    require(0<len(raw)<128*1024,"inventory-size")
    out=[]
    for line in raw.decode("ascii").splitlines():
        v=tuple(line.split("\t"));require(len(v)==5 and v[1].isdecimal(),"inventory-columns")
        out.append(v)
    require(len(out)==len(set(out))==n,"inventory-unique-count")
    return set(out)
def expected_state(before,lock):
    expected=set(before);seen=set();old=set()
    for row in lock["packages"]:
        x=tuple(row["identity"])
        require(len(x)==5 and x not in seen and x not in before,"lock-identity")
        if row["action"]=="upgrade":
            y=tuple(row["replaces"]);require(y in before and y[0]==x[0] and y[4]==x[4] and y not in old,"replacement")
            expected.remove(y);old.add(y)
        else:require(row["action"] in ("target","dependency") and "replaces" not in row,"lock-action")
        expected.add(x);seen.add(x)
    require(len(seen)==185 and len(old)==5 and len(expected)==622,"exact-transaction-counts")
    return expected
def parse_sig(raw,paths):
    expected={str(p)+": digests signatures OK" for p in paths}
    lines=raw.decode("ascii").splitlines()
    require(len(lines)==len(set(lines))==len(expected) and set(lines)==expected,"signature-output")
def read_exact(path,n,h):
    s=path.lstat();require(stat.S_ISREG(s.st_mode) and s.st_size==n,"payload-file")
    fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW);d=hashlib.sha256();count=0
    with os.fdopen(fd,"rb") as f:
        before=os.fstat(f.fileno());require(before.st_ino==s.st_ino and before.st_dev==s.st_dev and before.st_size==n,"payload-race")
        while data:=f.read(1024*1024):
            count+=len(data);require(count<=n,"payload-overlong");d.update(data)
        after=os.fstat(f.fileno())
        require((before.st_ino,before.st_size,before.st_mtime_ns,before.st_ctime_ns)==(after.st_ino,after.st_size,after.st_mtime_ns,after.st_ctime_ns),"payload-changed")
    require(count==n and d.hexdigest()==h,"payload-sha")
def run(args,seconds=20,limit=MAX_OUT,observer=None):
    deadline=time.monotonic()+seconds
    env={"PATH":"/usr/sbin:/usr/bin:/sbin:/bin","HOME":str(WORK),"LANG":"C","LC_ALL":"C"}
    p=subprocess.Popen(args,env=env,cwd=WORK,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,start_new_session=True)
    data=bytearray()
    try:
        os.set_blocking(p.stdout.fileno(),False)
        with selectors.DefaultSelector() as sel:
            sel.register(p.stdout,selectors.EVENT_READ)
            while True:
                require(time.monotonic()<deadline,"command-time")
                guard()
                if observer is not None:observer(p.pid)
                if sel.select(.1):
                    try:chunk=os.read(p.stdout.fileno(),65536)
                    except BlockingIOError:continue
                    if not chunk:break
                    require(len(data)+len(chunk)<=limit,"command-output");data.extend(chunk)
        return p.wait(timeout=2),bytes(data)
    finally:
        if p.poll() is None:
            os.killpg(p.pid,signal.SIGTERM)
            try:p.wait(timeout=3)
            except subprocess.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.wait(timeout=2)
def emit(fd,b):
    view=memoryview(b)
    while view:
        n=os.write(fd,view);require(n>0,"serial-write");view=view[n:]
def marker(fd,s):emit(fd,(s+"\n").encode("ascii"))
def framed(fd,label,b):
    a=base64.b64encode(b).decode("ascii");parts=[a[i:i+768] for i in range(0,len(a),768)]
    marker(fd,f"MPW4_{label}_BEGIN bytes={len(b)} sha256={sha(b)} chunks={len(parts)}")
    for i,p in enumerate(parts):marker(fd,f"MPW4_{label}_PART {i} {p}")
    marker(fd,f"MPW4_{label}_END")
def inventory(n=442):
    c,b=run(["/usr/bin/rpm","-qa","--qf","%{NAME}\t%{EPOCHNUM}\t%{VERSION}\t%{RELEASE}\t%{ARCH}\n"],seconds=20,limit=128*1024)
    require(c==0,"inventory-query")
    return read_rows(b,n)
def child_pids(pid):
    seen=set();todo=[pid]
    while todo:
        n=todo.pop()
        if n in seen:continue
        require(len(seen)<96,"owned-child-bound")
        try:a=(Path(f"/proc/{n}/task/{n}/children")).read_text().split()
        except FileNotFoundError:continue
        seen.add(n);require(all(v.isdecimal() for v in a),"owned-child-list")
        todo.extend(map(int,a))
    return seen-{pid}
def renderer_proof(fd):
    import sys
    sys.path.insert(0,"/usr/local/libexec")
    from owned_render_evidence import renderer_process_status
    user=pwd.getpwnam("mpfixture");require(user.pw_uid>0 and user.pw_shell=="/usr/sbin/nologin","fixture-user")
    require(len(os.getgrouplist(user.pw_name,user.pw_gid))==1,"fixture-groups")
    c,b=run(["/usr/bin/rpm","-qf","--qf","%{NAME}\n","/usr/lib64/chromium-browser/chromium-browser"])
    require(c==0 and b.strip()==b"chromium","browser-package")
    c,b=run(["/usr/bin/rpm","--verify","chromium","chromium-common"],seconds=50)
    framed(fd,"CHROMIUM_RPM_VERIFY",b);require(c==0 and not b.strip(),"browser-package-verify")
    root=Path("/var/tmp/mpw4-owned-render");root.mkdir(mode=0o700);os.chown(root,user.pw_uid,user.pw_gid)
    request=root/"renderer-observe.json";receipt=root/"renderer-kernel-receipt.json";observed=[]
    def observe(runuser_pid):
        if observed or not request.exists():return
        st=request.lstat();require(stat.S_ISREG(st.st_mode) and st.st_uid==user.pw_uid and st.st_size<=1024 and st.st_nlink==1,"render-observe-request")
        with os.fdopen(os.open(request,os.O_RDONLY|os.O_NOFOLLOW),"rb") as f:
            raw=f.read(1025)
        try:r=json.loads(raw)
        except json.JSONDecodeError:return # worker still writing its tiny exact request
        pid=r["browserPID"];uid=r["uid"]
        require(isinstance(pid,int) and uid==user.pw_uid and pid in child_pids(runuser_pid),"owned-browser-parent")
        binary=Path("/usr/lib64/chromium-browser/chromium-browser")
        require(Path(f"/proc/{pid}/exe").resolve(strict=True)==binary,"owned-browser-executable")
        statuses=[]
        for child in child_pids(pid):
            q=Path(f"/proc/{child}")
            try:
                args=(q/"cmdline").read_bytes().split(b"\0")
                if b"--type=renderer" not in args:continue
                require((q/"exe").resolve(strict=True)==binary,"renderer-executable")
                statuses.append(renderer_process_status((q/"status").read_bytes(),uid))
            except FileNotFoundError:continue
        require(0<len(statuses)<=16,"owned-renderer-count")
        value={"browserPID":pid,"uid":uid,"rendererProcesses":statuses}
        a=(json.dumps(value,sort_keys=True)+"\n").encode()
        # Exclusive root-owned response; independent root receipt is retained
        # in our memory and serial instead of trusting a child file.
        with os.fdopen(os.open(receipt,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW,0o444),"wb") as f:
            f.write(a);f.flush();os.fsync(f.fileno())
        observed.append(value);framed(fd,"CHROMIUM_KERNEL_OBSERVED",a)
    c,b=run(["/usr/sbin/runuser","-u","mpfixture","--","/usr/bin/python3","/usr/local/libexec/mpw4-owned-renderer.py"],seconds=150,observer=observe)
    framed(fd,"CHROMIUM_RENDER_EVIDENCE",b)
    require(c==0 and len(observed)==1,"stock-renderer-run")
    r=json.loads(b);require(r["rendererProcesses"]==observed[0]["rendererProcesses"] and r["cleanStop"] and r["providerRuns"]==0,"render-observation")
    require(r["sandbox"]=={"stockNamespace":True,"pidNamespace":True,"networkNamespace":True,"seccompBPF":True,"seccompTSYNC":True,"overall":True},"sandbox")
    require(r["ownedDOM"]["ownedMarker"]=="MPW4-OWNED-RESOURCE-V1" and r["ownedPNG"]["width"]==640 and r["ownedPNG"]["height"]==360 and r["guestProbeBefore"]==[111,111] and r["guestProbeAfter"]==[111,111] and r["browserLoopbackRefusal"]==[True,True],"renderer-actual")
    marker(fd,"MPW4_STOCK_OWNED_RENDERER_COMPLETE")
def main():
    require(APPROVED_SIGNED_CLOSURE and os.getuid()==0 and os.uname().machine=="aarch64","profile")
    os.mkdir(WORK,0o700);os.mkdir(MOUNT,0o700);guard(2*1024**3 if APPROVED_EXACT_INSTALL else 1024**3)
    fd=None
    for d in ("/dev/hvc0","/dev/ttyAMA0","/dev/ttyS0"):
        if Path(d).is_char_device():fd=os.open(d,os.O_WRONLY|os.O_NOCTTY);break
    require(fd is not None,"serial")
    mounted=False
    try:
        release=Path("/etc/os-release").read_text().splitlines()
        require("ID=fedora" in release and any(x in release for x in ('VERSION_ID="45"',"VERSION_ID=45")),"stock-fedora")
        c,b=run(["/usr/sbin/getenforce"],seconds=5);require(c==0 and b.strip()==b"Enforcing","SELinux")
        c,b=run(["/usr/sbin/blkid","-L","MPW4RPM"],seconds=5);dev=b.decode("ascii").strip()
        require(c==0 and re.fullmatch(r"/dev/vd[a-z][0-9]*",dev) and Path(dev).is_block_device(),"owned-device")
        c,b=run(["/usr/sbin/blockdev","--getro",dev],seconds=5);require(c==0 and b.strip()==b"1","read-only-device")
        c,b=run(["/usr/bin/mount","-t","iso9660","-o","ro,nosuid,nodev,noexec",dev,str(MOUNT)],seconds=10);require(c==0,"payload-mount");mounted=True
        c,b=run(["/usr/bin/findmnt","-n","-o","OPTIONS","--target",str(MOUNT)],seconds=5)
        require(c==0 and {"ro","nosuid","nodev","noexec"}<=set(b.decode().strip().split(",")),"mount-flags")
        lock_path=MOUNT/"lock.json";require(lock_path.stat().st_size<262144 and sha(lock_path.read_bytes())==LOCK_SHA,"lock-sha")
        x=json.loads(lock_path.read_bytes());require(x["inboundCount"]==185 and x["totalRPMBytes"]==285354811 and not x["closureAccepted"],"lock")
        key=MOUNT/"fedora45.asc";read_exact(key,1672,KEY_SHA)
        files=[MOUNT/f"p{i:03d}.rpm" for i in range(1,186)]
        require({p.name for p in MOUNT.iterdir()}=={"lock.json","fedora45.asc"}|{p.name for p in files},"payload-members")
        for p,row in zip(files,x["packages"]):guard();read_exact(p,row["rpmBytes"],row["rpmSHA256"])
        before=inventory();require(sha(identity_bytes(before))==BEFORE_SHA,"baseline-442")
        after=expected_state(before,x)
        marker(fd,"MPW4_ALL_185_ARCHIVE_HASHES_AND_BASELINE_OK")
        keys=WORK/"keys";keys.mkdir(mode=0o700)
        # Explicit isolated filesystem keystore, strong digests and signatures.
        # No global trust import or obsolete algorithms enabled.
        macros=["--define","_keyring fs","--define","_keyringpath "+str(keys),"--define","_pkgverify_level all"]
        k=["/usr/bin/rpmkeys"]+macros
        c,b=run(k+["--list"]);require(c==0 and not b.strip(),"empty-keyring")
        c,b=run(k+["--checksig",str(files[0])]);framed(fd,"RPM_EMPTY_KEY",b)
        require(c!=0,"untrusted-package-accepted")
        c,b=run(k+["--import",str(key)]);require(c==0,"exact-key-import")
        c,b=run(k+["--list"]);framed(fd,"RPM_TRUST_KEY",b)
        keyrows=b.decode("ascii").splitlines()
        require(c==0 and len(keyrows)==1 and keyrows[0].split()[0].lower()==KEY_FPR,"sole-Fedora45-key")
        c,b=run(k+["--checksig",*map(str,files)],seconds=120);framed(fd,"RPM_ALL_SIGNATURES",b)
        require(c==0,"signature-exit");parse_sig(b,files)
        rpm=["/usr/bin/rpm"]+macros
        c,b=run(rpm+["--query","--package","--qf","%{NAME}\t%{EPOCHNUM}\t%{VERSION}\t%{RELEASE}\t%{ARCH}\n",*map(str,files)],seconds=80,limit=128*1024)
        require(c==0 and read_rows(b,185)=={tuple(row["identity"]) for row in x["packages"]},"exact-rpm-NEVRA");framed(fd,"RPM_PACKAGE_IDENTITIES",b)
        marker(fd,"MPW4_ALL_185_SIGNATURES_AND_NEVRA_OK")
        # Real stock RPM test: dependencies and conflicts enabled, no
        # install scripts/production state until actual test and review.
        c,b=run(rpm+["--upgrade","--test",*map(str,files)],seconds=120)
        framed(fd,"RPM_TRANSACTION_TEST",b);require(c==0 and inventory()==before,"transaction-test")
        marker(fd,"MPW4_RPM_TEST_OK_BASELINE_UNCHANGED")
        if APPROVED_EXACT_INSTALL:
            guard(2*1024**3)
            c,b=run(rpm+["--upgrade",*map(str,files)],seconds=240)
            framed(fd,"RPM_INSTALL_OUTPUT",b);require(c==0,"rpm-install")
            actual=inventory(622);require(actual==after,"installed-diff")
            framed(fd,"RPM_FINAL_INVENTORY",identity_bytes(actual))
            marker(fd,"MPW4_EXACT_180_INSTALLS_5_REPLACEMENTS_OK")
            if APPROVED_EXACT_RENDER:renderer_proof(fd)
        else:
            marker(fd,"MPW4_SIGNATURE_AND_TRANSACTION_ONLY_NO_INSTALL")
    except (ValueError,OSError,UnicodeError,subprocess.SubprocessError) as exc:
        err=str(exc);marker(fd,"MPW4_RPM_TRUST_REFUSED "+(err if re.fullmatch(r"[a-zA-Z0-9_-]{1,80}",err) else type(exc).__name__));raise
    finally:
        if mounted:
            c=subprocess.run(["/usr/bin/umount",str(MOUNT)],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=10).returncode
            if c:marker(fd,"MPW4_RPM_PAYLOAD_UNMOUNT_REFUSED")
        os.close(fd)
if __name__=="__main__":main()
