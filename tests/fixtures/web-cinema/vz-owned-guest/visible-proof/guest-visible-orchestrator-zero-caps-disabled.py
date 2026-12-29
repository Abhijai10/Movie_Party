"""Owned stock633 actual no-NIC DRM/Wayland browser proof.
No RPM install, module loading command, credentials, host/third-party capture.
"""
import errno,json,os,pathlib,pwd,grp,re,stat,subprocess,time
from owned_zero_capability import read_zero_status
import guest_signed_closure as support
from fresh_serial_evidence import SerialSpool
from owned_visible_render_evidence import renderer_process_status,owned_dom,owned_png,sandbox_dom
APPROVED_VISIBLE_PROOF=False
INVENTORY="fc72a438b097b4147152586b24b96a498d3dde8893e7e3918aaeb86b091fe925"
NAMES={"weston","weston-libs","libdisplay-info","libevdev","libglvnd-gles","libinput","libseat","libwacom","libwacom-data","libwayland-server","mtdev","chromium","chromium-common"}
ROOT=pathlib.Path("/var/tmp/mpw4-owned-visible-render")
UNIT="mpw4-owned-visible-proof.service"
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
def owned_zero(pid,main,uid,gid,exe):
    need(type(pid)==int and 0<pid<2**31 and (pid==main or pid in support.child_pids(main)),"exact-zero-owner-ancestry")
    proc=pathlib.Path(f"/proc/{pid}");binary=pathlib.Path(exe).resolve(strict=True)
    need((proc/"exe").resolve(strict=True)==binary,"exact-zero-owner-exe")
    def starttime():
        with (proc/"stat").open("rb") as f:data=f.read(4097)
        need(len(data)<=4096,"owned-starttime-cap")
        fields=data.decode("ascii").rsplit(")",1)[1].split()
        need(len(fields)>19 and fields[19].isdigit(),"owned-starttime")
        return fields[19]
    start=starttime();reading=read_zero_status(proc/"status",uid,gid)
    need(starttime()==start and (proc/"exe").resolve(strict=True)==binary and (pid==main or pid in support.child_pids(main)),"stable-zero-owner")
    return reading
def stock_setpriv():
    p=pathlib.Path("/usr/bin/setpriv")
    st=p.lstat();need(p.resolve(strict=True)==p and stat.S_ISREG(st.st_mode) and st.st_uid==0 and st.st_nlink>=1 and not st.st_mode&(stat.S_ISUID|stat.S_ISGID),"stock-nonsetid-setpriv")
    try:cap=os.getxattr(p,"security.capability")
    except OSError as e:need(e.errno in (errno.ENODATA,errno.ENOTSUP),"setpriv-filecap-unreadable");cap=b""
    need(not cap,"stock-setpriv-no-filecap")
    c,out=support.run(["/usr/bin/rpm","-qf","--qf","%{NAME}\\t%{VERSION}\\t%{RELEASE}\\t%{ARCH}\\n","/usr/bin/setpriv"],seconds=5,limit=2048)
    parts=out.decode("ascii").strip().split("\t")
    need(c==0 and len(parts)==4 and parts[0] in ("util-linux","util-linux-core") and parts[1:]==["2.42.4","1.fc45","aarch64"],"exact-stock-setpriv-owner")
    c,out=support.run(["/usr/bin/rpm","--verify","--noscripts",parts[0]],seconds=20,limit=65536)
    need(c==0 and not out.strip(),"stock-setpriv-package-integrity")
    c,out=support.run(["/usr/bin/setpriv","--version"],seconds=5,limit=2048);need(c==0 and b"2.42.4" in out and b"util-linux" in out,"stock-setpriv-version")
    return {"package":parts[0],"version":parts[1],"release":parts[2],"arch":parts[3],"nonSetID":True,"noFileCapability":True,"verifiedInstalled":True}
def show(field):
    p=subprocess.run(["/usr/bin/systemctl","show",UNIT,"--property="+field,"--value"],stdin=subprocess.DEVNULL,capture_output=True,timeout=3)
    need(p.returncode==0 and len(p.stdout)<256,"owned-unit-query")
    return p.stdout.decode("ascii").strip()
def main():
    need(APPROVED_VISIBLE_PROOF and os.getuid()==0 and os.uname().machine=="aarch64","reviewed-visible-profile")
    support.WORK=pathlib.Path("/var/tmp/mpw4-visible-proof")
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
        frame("VIS_STOCK633",raw)
        c,b=support.run(["/usr/bin/rpm","--verify","--noscripts",*sorted(NAMES)],seconds=40);frame("VIS_RPM_VERIFY",b);need(c==0 and not b.strip(),"installed-graphics-integrity")
        deadline=time.monotonic()+12
        while time.monotonic()<deadline:
            try:initial=drm();break
            except (OSError,ValueError):time.sleep(.25)
        else:raise ValueError("stock-virtio-gpu-unavailable")
        frame("VIS_DRM_PRE",json.dumps(initial,sort_keys=True).encode())
        frame("VIS_SETPRIV_STOCK",json.dumps(stock_setpriv(),sort_keys=True).encode())
        need(show("LoadState")=="not-found","owned-transient-unit-collision")
        tty=pathlib.Path("/dev/tty7");need(tty.is_char_device(),"guest-virtual-terminal")
        c,b=support.run(["/usr/bin/systemctl","is-active","getty@tty7.service"],seconds=5);need(c!=0 and b.strip() in (b"inactive",b"unknown",b"failed"),"VT7-already-owned")
        # Normal stock local guest VT only. No host keyboard or pointer injection.
        c,b=support.run(["/usr/bin/chvt","7"],seconds=5);need(c==0 and pathlib.Path("/sys/class/tty/tty0/active").read_text().strip()=="tty7","guest-VT7")
        args=["/usr/bin/systemd-run","--wait","--collect","--unit="+UNIT,"--uid="+str(uid),"--gid="+str(gid),"--property=PAMName=login","--property=TTYPath=/dev/tty7","--property=TTYReset=yes","--property=TTYVHangup=yes","--property=TTYVTDisallocate=yes","--property=StandardInput=tty-fail","--property=UtmpIdentifier=tty7","--property=UtmpMode=user","--property=KillMode=control-group","--property=RuntimeMaxSec=150","--property=TimeoutStopSec=10","--setenv=XDG_SESSION_TYPE=wayland","--setenv=XDG_SEAT=seat0","--setenv=XDG_VTNR=7","/usr/bin/setpriv","--ambient-caps=-all","--inh-caps=-all","--","/usr/bin/python3","/usr/local/libexec/mpw4-visible-session.py"]
        with (support.WORK/"systemd-run.log").open("xb") as log:
            proc_env={"PATH":"/usr/bin:/bin:/usr/sbin:/sbin","LANG":"C","LC_ALL":"C","HOME":str(support.WORK)}
            service=subprocess.Popen(args,env=proc_env,stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT,start_new_session=True);started=True
            deadline=time.monotonic()+150;request=ROOT/"renderer-observe.json";wait_started=None
            while service.poll() is None:
                need(time.monotonic()<deadline and log.tell()<131072,"visible-service-bound");support.guard()
                if observed is None and request.exists():
                    try:r=json.loads(path_bytes(request,uid,1024))
                    except json.JSONDecodeError:time.sleep(.1);continue
                    p=r.get("browserPID");reported=r.get("rendererPIDs")
                    need(set(r)=={"browserPID","uid","rendererPIDs"} and r["uid"]==uid and type(p)==int and 0<p<2**31 and isinstance(reported,list) and 0<len(reported)<=16 and all(type(x)==int and 0<x<2**31 for x in reported) and len(set(reported))==len(reported),"owned-render-request")
                    main=show("MainPID");need(main.isdecimal() and int(main)>0,"owned-service-pid");main=int(main)
                    try:tree=support.child_pids(main);browser_tree=support.child_pids(p)
                    except FileNotFoundError:time.sleep(.1);continue
                    if wait_started is None:wait_started=time.monotonic()
                    if p not in tree or not set(reported)<=browser_tree:
                        need(time.monotonic()-wait_started<5,"owned-renderer-ancestry");time.sleep(.1);continue
                    binary=pathlib.Path("/usr/lib64/chromium-browser/chromium-browser")
                    need(pathlib.Path(f"/proc/{p}/exe").resolve(strict=True)==binary,"owned-browser-exe")
                    statuses=[]
                    incomplete=False
                    for child in reported:
                        q=pathlib.Path(f"/proc/{child}")
                        try:
                            need((q/"exe").resolve(strict=True)==binary and support.renderer_token((q/"cmdline").read_bytes(),binary),"owned-renderer-exe")
                            statuses.append(renderer_process_status((q/"status").read_bytes(),uid))
                        except FileNotFoundError:
                            need(time.monotonic()-wait_started<5,"owned-renderer-disappeared");incomplete=True;break
                    if incomplete:time.sleep(.1);continue
                    w=json.loads(path_bytes(ROOT/"weston-owner.json",uid,1024));wp=w["pid"]
                    need(w["uid"]==uid and type(wp)==int and wp in tree and pathlib.Path(f"/proc/{wp}/exe").resolve(strict=True)==pathlib.Path("/usr/bin/weston").resolve(strict=True),"owned-weston-process")
                    session_caps=owned_zero(main,main,uid,gid,"/usr/bin/python3")
                    need(session_caps==json.loads(path_bytes(ROOT/"session-zero-capability.json",uid,2048)),"independent-session-capability-match")
                    weston_caps=owned_zero(wp,main,uid,gid,"/usr/bin/weston")
                    browser_caps=owned_zero(p,main,uid,gid,str(binary))
                    observed={"browserPID":p,"uid":uid,"gid":gid,"rendererProcesses":statuses,
                              "sessionCapability":session_caps,"westonCapability":weston_caps,"browserCapability":browser_caps}
                    tmp=ROOT/"renderer-kernel-receipt.tmp"
                    with os.fdopen(os.open(tmp,os.O_CREAT|os.O_EXCL|os.O_WRONLY|os.O_NOFOLLOW,0o444),"wb") as f:f.write(json.dumps(observed,sort_keys=True).encode());f.flush();os.fsync(f.fileno())
                    os.link(tmp,ROOT/"renderer-kernel-receipt.json",follow_symlinks=False);tmp.unlink()
                    frame("VIS_KERNEL_RENDERERS",json.dumps(observed,sort_keys=True).encode())
                if observed is not None and shown is None and (ROOT/"pre-close-probes.json").exists():
                    try:z=json.loads(path_bytes(ROOT/"pre-close-probes.json",uid,1024))
                    except json.JSONDecodeError:time.sleep(.1);continue
                    need(z["guestProbeBefore"]==z["guestProbeAfter"]==[111,111] and z["browserLoopbackRefusal"]==[True,True] and "159.0.8154.112" in z["version"],"no-egress-browser")
                    pic=owned_png(path_bytes(ROOT/"owned-render.png",uid,2*1024**2));dom=owned_dom(path_bytes(ROOT/"owned-dom.txt",uid,256*1024))
                    sand=sandbox_dom(path_bytes(ROOT/"sandbox-dom.txt",uid,256*1024))
                    output=drm();need(output["connectors"][0]["enabled"]=="enabled","actual-enabled-DRM-output")
                    props=json.loads(path_bytes(ROOT/"visible-session.json",uid,1024))
                    need(props=={"Active":"yes","Remote":"no","Seat":"seat0","TTY":"tty7","Type":"wayland","User":str(uid)},"actual-logind")
                    shown={"ownedPNG":pic,"ownedDOM":dom,"sandbox":sand,"probes":z,"drm":output,"logind":props}
                    frame("VIS_ACTUAL_GUEST_OUTPUT",json.dumps(shown,sort_keys=True).encode())
                    mark("MPW4_VISIBLE_READY_FOR_VIEW")
                time.sleep(.1)
            need(service.returncode==0 and observed is not None and shown is not None,"visible-session-exit")
        result=json.loads(path_bytes(ROOT/"visible-session-complete.json",uid,32768))
        browser=result["browser"]
        need(result["westonCleanStop"] and result["westonExit"]==0 and browser["cleanStop"] and browser["providerRuns"]==0 and browser["rendererProcesses"]==observed["rendererProcesses"] and all(browser[k]==shown[k] for k in ("ownedPNG","ownedDOM","sandbox")),"owned-session-clean")
        frame("VIS_SESSION_COMPLETE",json.dumps(result,sort_keys=True).encode())
        frame("VIS_WESTON_LOG",path_bytes(ROOT/"weston.log",uid,131072))
        after=support.inventory(633);need(after==before,"unchanged-633")
        complete_deadline=time.monotonic()+3
        while time.monotonic()<complete_deadline:
            if show("LoadState")=="not-found":break
            time.sleep(.1)
        else:raise ValueError("owned-transient-service-not-collected")
        mark("MPW4_VISIBLE_SYNTHETIC_GUEST_COMPLETE");status=0
    except (ValueError,OSError,UnicodeError,subprocess.SubprocessError,KeyError,TypeError) as e:
        message=str(e)[:300];frame("VIS_REFUSAL",message.encode("utf-8",errors="replace"))
        for n in ("weston.log","weston-console.log","visible-browser-result.log","browser.log"):
            p=ROOT/n
            if p.is_file() and not p.is_symlink():
                try:frame("VIS_FAILURE_"+n.upper().replace(".","_").replace("-","_"),path_bytes(p,uid,131072))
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
