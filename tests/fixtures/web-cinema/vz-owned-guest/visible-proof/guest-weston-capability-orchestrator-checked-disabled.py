"""Owned stock633 actual no-NIC DRM/Wayland browser proof.
No RPM install, module loading command, credentials, host/third-party capture.
"""
import json,os,pathlib,pwd,re,stat,subprocess,time
import guest_signed_closure as support
from fresh_serial_evidence import SerialSpool
APPROVED_WESTON_DIAGNOSTIC=False
INVENTORY="fc72a438b097b4147152586b24b96a498d3dde8893e7e3918aaeb86b091fe925"
NAMES={"weston","weston-libs","libdisplay-info","libevdev","libglvnd-gles","libinput","libseat","libwacom","libwacom-data","libwayland-server","mtdev","chromium","chromium-common"}
ROOT=pathlib.Path("/var/tmp/mpw4-owned-visible-render")
UNIT="mpw4-owned-weston-diagnostic.service"
need=support.require
def path_bytes(p,uid,cap):
    a=p.lstat();need(stat.S_ISREG(a.st_mode) and a.st_uid==uid and a.st_nlink==1 and 0<a.st_size<=cap,"owned-result-file")
    with os.fdopen(os.open(p,os.O_RDONLY|os.O_NOFOLLOW),"rb") as f:
        need(os.fstat(f.fileno()).st_ino==a.st_ino,"owned-result-race");data=f.read(cap+1)
    need(len(data)==a.st_size,"owned-result-length");return data
def drm(sysroot=pathlib.Path("/sys")):
    # Linux DRM is registered against the PCI *transport parent*. The stock
    # virtio GPU driver binds the virtio child of that exact PCI device.
    # Verify the actual canonical relationship, rather than accepting either
    # unrelated driver name from somewhere in sysfs.
    def small(p,cap=4096):
        with p.open("rb") as f:b=f.read(cap+1)
        need(0<len(b)<=cap,"owned-DRM-sysfs-field")
        return b.decode("ascii").strip()
    def resolve(p):return p.resolve(strict=True)
    def num(p,expected):return int(small(p,128),0)==expected
    base=sysroot/"class/drm"
    cards=[p for p in base.iterdir() if re.fullmatch(r"card\d+",p.name)]
    need(len(cards)==1,"one-owned-DRM-card")
    card=cards[0];card_real=resolve(card);pci=resolve(card/"device")
    need(card_real.parent.name=="drm" and card_real.parent.parent==pci and
         re.fullmatch(r"[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]",pci.name) is not None and
         resolve(sysroot/"bus/pci/devices"/pci.name)==pci and
         resolve(pci/"driver")==resolve(sysroot/"bus/pci/drivers/virtio-pci") and
         num(pci/"vendor",0x1af4) and num(pci/"device",0x1050),"owned-virtio-PCI-parent")
    devices=list((sysroot/"bus/virtio/devices").iterdir())
    need(len(devices)<=64,"virtio-bounded-inventory")
    gpu=[]
    for entry in devices:
        if not re.fullmatch(r"virtio\d+",entry.name):continue
        if num(entry/"device",0x0010):gpu.append(entry)
    need(len(gpu)==1,"one-GPU-virtio-child")
    child=gpu[0];real=resolve(child)
    need(real.parent==pci and real.name==child.name and
         resolve(pci/child.name)==real and num(real/"vendor",0x1af4) and
         num(real/"device",0x0010) and
         resolve(real/"driver")==resolve(sysroot/"bus/virtio/drivers/virtio_gpu") and
         (sysroot/"module/virtio_gpu").is_dir(),"exact-bound-GPU-child")
    connectors=[]
    for p in base.glob(card.name+"-*"):
        if not (p/"status").exists():continue
        need(resolve(p).parent==card_real,"owned-DRM-connector-ancestry")
        need(small(p/"status",128)=="connected","owned-DRM-connected")
        need("1024x640" in small(p/"modes").splitlines(),"owned-1024x640-mode")
        enabled=small(p/"enabled",128)
        need(enabled in ("enabled","disabled"),"owned-DRM-connector-state")
        connectors.append({"connector":p.name,"status":"connected","enabled":enabled,"modePresent":True})
    need(len(connectors)==1,"one-owned-DRM-connector")
    return {"driver":"virtio_gpu","card":card.name,"connectors":connectors,
            "topology":{"pciAddress":pci.name,"pciVendor":"1af4","pciDevice":"1050",
                        "pciDriver":"virtio-pci","virtioDevice":child.name,
                        "virtioID":"0010","virtioVendor":"1af4","virtioDriver":"virtio_gpu",
                        "canonicalParent":True,"stockModuleLoaded":True}}
def show(field):
    p=subprocess.run(["/usr/bin/systemctl","show",UNIT,"--property="+field,"--value"],stdin=subprocess.DEVNULL,capture_output=True,timeout=3)
    need(p.returncode==0 and len(p.stdout)<256,"owned-unit-query")
    return p.stdout.decode("ascii").strip()
def process_status(b):
    need(len(b)<=16384,"owned-proc-status-cap")
    fields=dict(x.split(":",1) for x in b.decode("ascii").splitlines() if ":" in x)
    wanted=("Uid","Gid","CapInh","CapPrm","CapEff","CapBnd","CapAmb","NoNewPrivs","Seccomp","Seccomp_filters","PPid")
    need(all(k in fields for k in wanted),"owned-weston-missing-status-field")
    values={k:fields[k].strip() for k in wanted}
    need(all(re.fullmatch(r"\d+(?:\s+\d+){3}",values[k]) for k in ("Uid","Gid")) and
         all(re.fullmatch(r"[0-9a-f]{16}",values[k]) for k in ("CapInh","CapPrm","CapEff","CapBnd","CapAmb")) and
         all(values[k].isdigit() for k in ("NoNewPrivs","Seccomp","Seccomp_filters","PPid")),"owned-weston-status-shape")
    return values
def proc_identity(pid,uid,gid,mainpid):
    # Observe only exact invocation-owned compositor PID after independent
    # service ancestry, executable and stable process identity checks.
    need(type(pid)==int and 0<pid<2**31 and type(mainpid)==int and mainpid>0,"owned-weston-pid")
    need(pid in support.child_pids(mainpid),"owned-weston-ancestry")
    proc=pathlib.Path(f"/proc/{pid}");binary=pathlib.Path("/usr/bin/weston").resolve(strict=True)
    need((proc/"exe").resolve(strict=True)==binary,"stock-weston-executable")
    def starttime():
        with (proc/"stat").open("rb") as f:b=f.read(4097)
        need(len(b)<=4096,"owned-proc-stat-cap")
        x=b.decode("ascii").rsplit(")",1)[1].split()
        need(len(x)>19 and x[19].isdigit(),"owned-proc-starttime")
        return x[19]
    first=starttime()
    with (proc/"status").open("rb") as f:b=f.read(16385)
    values=process_status(b)
    need(starttime()==first and (proc/"exe").resolve(strict=True)==binary and pid in support.child_pids(mainpid),"stable-owned-weston-process")
    f=binary.stat()
    need(stat.S_ISREG(f.st_mode) and f.st_uid==0 and f.st_nlink>=1,"stock-owned-file")
    try:cap=os.getxattr(binary,"security.capability").hex()
    except OSError as e:
        import errno
        need(e.errno in (errno.ENODATA,errno.ENOTSUP),"stock-capability-metadata-unreadable")
        cap=None
    need(cap is None or len(cap)<=128,"stock-capability-metadata-cap")
    return {"pid":pid,"serviceMainPID":mainpid,"expectedUID":uid,"expectedGID":gid,
            "starttime":first,"verifiedAncestry":True,"verifiedExecutable":str(binary),
            "status":values,"file":{"uid":f.st_uid,"gid":f.st_gid,"mode":oct(f.st_mode),"securityCapabilityHex":cap},
            "strictUID":values["Uid"].split()==[str(uid)]*4,
            "strictEffectiveCapabilitiesZero":values["CapEff"]=="0000000000000000"}
def main():
    need(APPROVED_WESTON_DIAGNOSTIC and os.getuid()==0 and os.uname().machine=="aarch64","reviewed-visible-profile")
    support.WORK=pathlib.Path("/var/tmp/mpw4-weston-diagnostic")
    support.WORK.mkdir(mode=0o700);support.guard(1024**3)
    fd=SerialSpool(support.WORK/"serial-proof.spool");status=1;service=None;started=False;observed=None;shown=None
    user=pwd.getpwnam("mpfixture");uid=user.pw_uid;gid=user.pw_gid
    need(uid>0 and user.pw_shell=="/usr/sbin/nologin" and len(os.getgrouplist(user.pw_name,gid))==1,"fixture-user")
    ROOT.mkdir(mode=0o700);os.chown(ROOT,uid,gid)
    def mark(s):support.marker(fd,s)
    def frame(l,b):support.framed(fd,l,b)
    try:
        c,b=support.run(["/usr/sbin/getenforce"],seconds=5);need(c==0 and b.strip()==b"Enforcing","stock-selinux")
        before=support.inventory(633);raw=support.identity_bytes(before);need(support.sha(raw)==INVENTORY and os.uname().release=="7.2.11-300.fc45.aarch64","exact633-and-kernel")
        frame("WCD_STOCK633",raw)
        c,b=support.run(["/usr/bin/rpm","--verify","--noscripts",*sorted(NAMES)],seconds=40);frame("WCD_RPM_VERIFY",b);need(c==0 and not b.strip(),"installed-graphics-integrity")
        deadline=time.monotonic()+12
        while time.monotonic()<deadline:
            try:initial=drm();break
            except (OSError,ValueError):time.sleep(.25)
        else:raise ValueError("stock-virtio-gpu-unavailable")
        frame("WCD_DRM_PRE",json.dumps(initial,sort_keys=True).encode())
        need(show("LoadState")=="not-found","owned-transient-unit-collision")
        tty=pathlib.Path("/dev/tty7");need(tty.is_char_device(),"guest-virtual-terminal")
        c,b=support.run(["/usr/bin/systemctl","is-active","getty@tty7.service"],seconds=5);need(c!=0 and b.strip() in (b"inactive",b"unknown",b"failed"),"VT7-already-owned")
        # Normal stock local guest VT only. No host keyboard or pointer injection.
        c,b=support.run(["/usr/bin/chvt","7"],seconds=5);need(c==0 and pathlib.Path("/sys/class/tty/tty0/active").read_text().strip()=="tty7","guest-VT7")
        args=["/usr/bin/systemd-run","--wait","--collect","--unit="+UNIT,"--uid="+str(uid),"--gid="+str(gid),"--property=PAMName=login","--property=TTYPath=/dev/tty7","--property=TTYReset=yes","--property=TTYVHangup=yes","--property=TTYVTDisallocate=yes","--property=StandardInput=tty-fail","--property=UtmpIdentifier=tty7","--property=UtmpMode=user","--property=KillMode=control-group","--property=RuntimeMaxSec=60","--property=TimeoutStopSec=10","--setenv=XDG_SESSION_TYPE=wayland","--setenv=XDG_SEAT=seat0","--setenv=XDG_VTNR=7","/usr/bin/python3","/usr/local/libexec/mpw4-weston-diagnostic-session.py"]
        with (support.WORK/"systemd-run.log").open("xb") as log:
            proc_env={"PATH":"/usr/bin:/bin:/usr/sbin:/sbin","LANG":"C","LC_ALL":"C","HOME":str(support.WORK)}
            service=subprocess.Popen(args,env=proc_env,stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT,start_new_session=True);started=True
            deadline=time.monotonic()+35
            while service.poll() is None:
                need(time.monotonic()<deadline and log.tell()<131072,"weston-diagnostic-service-bound");support.guard()
                marker=ROOT/"weston-owner.json"
                if observed is None and marker.exists():
                    try:w=json.loads(path_bytes(marker,uid,1024))
                    except json.JSONDecodeError:time.sleep(.1);continue
                    need(w["uid"]==uid and set(w)=={"pid","uid","stockVersion"} and "15.0.2" in w["stockVersion"],"stock-owned-Weston-marker")
                    main=show("MainPID");need(main.isdecimal() and int(main)>0,"owned-service-main-pid")
                    try:observed=proc_identity(w["pid"],uid,gid,int(main))
                    except FileNotFoundError:time.sleep(.1);continue
                    frame("WCD_OWNED_PROCESS",json.dumps(observed,sort_keys=True).encode())
                    tmp=ROOT/"weston-diagnostic-observed.tmp"
                    with os.fdopen(os.open(tmp,os.O_CREAT|os.O_EXCL|os.O_WRONLY|os.O_NOFOLLOW,0o444),"wb") as f:
                        f.write(json.dumps({"observed":True,"pid":w["pid"]},sort_keys=True).encode());f.flush();os.fsync(f.fileno())
                    os.link(tmp,ROOT/"weston-diagnostic-observed.json",follow_symlinks=False);tmp.unlink()
                time.sleep(.1)
            need(service.returncode==0 and observed is not None,"owned-Weston-diagnostic-stop")
        result=json.loads(path_bytes(ROOT/"weston-diagnostic-session-complete.json",uid,8192))
        need(result["westonCleanStop"] and result["westonExit"]==0 and result["browserRuns"]==0 and result["localSession"]=={"Active":"yes","Remote":"no","Seat":"seat0","TTY":"tty7","Type":"wayland","User":str(uid)},"actual-clean-stock-Weston")
        frame("WCD_SESSION_COMPLETE",json.dumps(result,sort_keys=True).encode())
        frame("WCD_WESTON_LOG",path_bytes(ROOT/"weston.log",uid,131072))
        after=support.inventory(633);need(after==before,"unchanged-633")
        complete_deadline=time.monotonic()+3
        while time.monotonic()<complete_deadline:
            if show("LoadState")=="not-found":break
            time.sleep(.1)
        else:raise ValueError("owned-transient-service-not-collected")
        mark("MPW4_WCD_READONLY_PROCESS_COMPLETE");status=0
    except (ValueError,OSError,UnicodeError,subprocess.SubprocessError,KeyError,TypeError) as e:
        message=str(e)[:300];frame("WCD_REFUSAL",message.encode("utf-8",errors="replace"))
        for n in ("weston.log","weston-console.log"):
            p=ROOT/n
            if p.is_file() and not p.is_symlink():
                try:frame("WCD_FAILURE_"+n.upper().replace(".","_").replace("-","_"),path_bytes(p,uid,131072))
                except (OSError,ValueError):pass
    finally:
        if started and service is not None and service.poll() is None:
            # Failure cleanup: stop only the unique invocation-owned unit.
            subprocess.run(["/usr/bin/systemctl","stop",UNIT],stdin=subprocess.DEVNULL,capture_output=True,timeout=12)
            try:service.wait(timeout=5)
            except subprocess.TimeoutExpired:service.terminate();service.wait(timeout=3)
            status=1
        fd.close()
    subprocess.run(["/usr/sbin/poweroff"],stdin=subprocess.DEVNULL,capture_output=True,timeout=10,check=True)
    return status
if __name__=="__main__":raise SystemExit(main())
