"""Owned stock633 graphics diagnostic, no module load or graphics client.
Read only fixed device metadata and relevant bounded stock kernel messages.
"""
import json,os,pathlib,re,subprocess
import guest_signed_closure as support
from fresh_serial_evidence import SerialSpool
APPROVED_DRM_READONLY_DIAGNOSTIC=False
EXPECTED633="fc72a438b097b4147152586b24b96a498d3dde8893e7e3918aaeb86b091fe925"
def need(ok,why):support.require(ok,why)
def small(path,limit=2048):
    p=pathlib.Path(path)
    try:
        with p.open("rb") as f:b=f.read(limit+1)
        need(len(b)<=limit,"sysfs-field-cap")
        return b.decode("ascii",errors="replace").strip()
    except FileNotFoundError:return None
def driver(p):
    try:return (p/"device/driver").resolve(strict=True).name
    except FileNotFoundError:return None
def drm_devices(root=pathlib.Path("/sys/class/drm")):
    if not root.is_dir():return {"classExists":False,"cards":[],"connectors":[]}
    paths=sorted(root.iterdir());need(len(paths)<=64,"DRM-path-count")
    cards=[];connectors=[]
    for p in paths:
        if re.fullmatch(r"card\d+",p.name):
            try:device=p.joinpath("device").resolve(strict=True).name
            except FileNotFoundError:device=None
            info=small(p/"device/uevent",2048)
            info=[] if info is None else [line for line in info.splitlines() if line.startswith(("DRIVER=","MODALIAS=","PCI_ID="))]
            cards.append({"name":p.name,"driver":driver(p),"dev":small(p/"dev"),"device":device,"deviceInfo":info})
        elif re.fullmatch(r"card\d+-[A-Za-z0-9_.-]{1,64}",p.name):
            modes=small(p/"modes",4096);connectors.append({"name":p.name,"status":small(p/"status"),"enabled":small(p/"enabled"),"modes":[] if modes is None else modes.splitlines()})
    return {"classExists":True,"cards":cards,"connectors":connectors}
def virtio_gpu_devices(root=pathlib.Path("/sys/bus/virtio/devices")):
    if not root.is_dir():return {"busExists":False,"devices":[],"gpu":[] }
    paths=sorted(root.iterdir());need(len(paths)<=64,"virtio-count")
    wanted=[];all_devices=[]
    for p in paths:
        if not re.fullmatch(r"virtio\d+",p.name):continue
        device=small(p/"device")
        try:d=(p/"driver").resolve(strict=True).name
        except FileNotFoundError:d=None
        # Device 16 (0x10) is the GPU device in the Virtio specification.
        gpu=False
        if device is not None:
            try:gpu=int(device,0)==16
            except ValueError:pass
        item={"name":p.name,"device":device,"vendor":small(p/"vendor"),"driver":d}
        all_devices.append(item)
        if gpu or d=="virtio_gpu":wanted.append({**item,"modalias":small(p/"modalias")})
    return {"busExists":True,"devices":all_devices,"gpu":wanted}
def main():
    need(APPROVED_DRM_READONLY_DIAGNOSTIC and os.getuid()==0 and os.uname().machine=="aarch64","reviewed-diagnostic")
    support.WORK=pathlib.Path("/var/tmp/mpw4-owned-drm-diagnostic")
    support.WORK.mkdir(mode=0o700);support.guard()
    fd=SerialSpool(support.WORK/"serial-proof.spool");status=1
    try:
        c,b=support.run(["/usr/sbin/getenforce"],seconds=5);need(c==0 and b.strip()==b"Enforcing","stock-selinux")
        before=support.inventory(633);need(support.sha(support.identity_bytes(before))==EXPECTED633 and os.uname().release=="7.2.11-300.fc45.aarch64","stock633")
        support.framed(fd,"DRMD_STOCK633",support.identity_bytes(before))
        report={"kernel":os.uname().release,"gpuModuleLoaded":pathlib.Path("/sys/module/virtio_gpu").exists(),"drm":drm_devices(),"virtioGPU":virtio_gpu_devices()}
        c,b=support.run(["/usr/sbin/modinfo","-k",report["kernel"],"-n","virtio_gpu"],seconds=5,limit=2048)
        report["modinfoExit"]=c;report["modinfo"]=b.decode("ascii",errors="replace").strip()
        support.framed(fd,"DRMD_SYSFS",json.dumps(report,sort_keys=True).encode())
        # Stock boot messages limited to the graphics/virtio prerequisite of
        # this disposable guest; no journal of other apps or user activity.
        c,b=support.run(["/usr/bin/journalctl","-k","-b","--no-pager","--output=short-monotonic",r"--grep=virtio_gpu|virtio-gpu|\bdrm\b|DRM|frame.?buffer|fbcon|GPU"],seconds=10,limit=64*1024)
        support.framed(fd,"DRMD_KERNEL_RELEVANT",b)
        support.marker(fd,"MPW4_DRMD_JOURNAL_EXIT="+str(c))
        need(c in (0,1),"kernel-log-query")
        need(support.inventory(633)==before,"stock633-unchanged")
        support.marker(fd,"MPW4_DRMD_READONLY_COMPLETE_NO_CLIENT_OR_MODULE_ACTION")
        status=0
    except (ValueError,OSError,subprocess.SubprocessError,UnicodeError) as e:
        support.framed(fd,"DRMD_REFUSAL",(type(e).__name__+":"+str(e)[:300]).encode())
    finally:fd.close()
    subprocess.run(["/usr/sbin/poweroff"],stdin=subprocess.DEVNULL,capture_output=True,timeout=10,check=True)
    return status
if __name__=="__main__":raise SystemExit(main())
