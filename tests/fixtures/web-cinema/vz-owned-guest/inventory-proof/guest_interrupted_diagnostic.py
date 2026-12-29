"""Owned post-interruption inventory and cloud-init evidence only.
No package install/change, browser or external network. Tracked disabled.
"""
import base64,hashlib,json,os,re,subprocess
from pathlib import Path

APPROVED_POST_INTERRUPTION_DIAGNOSTIC=False
def require(ok,why):
    if not ok:raise ValueError(why)
def sha(b):return hashlib.sha256(b).hexdigest()
def write(fd,b):
    view=memoryview(b)
    while view:
        n=os.write(fd,view);require(n>0,"serial-write");view=view[n:]
def marker(fd,x):write(fd,(x+"\n").encode())
def frame(fd,label,raw):
    require(len(raw)<=256*1024,"diagnostic-output-cap")
    text=base64.b64encode(raw).decode("ascii");parts=[text[i:i+768] for i in range(0,len(text),768)]
    marker(fd,f"MPW4_{label}_BEGIN bytes={len(raw)} sha256={sha(raw)} chunks={len(parts)}")
    for i,x in enumerate(parts):marker(fd,f"MPW4_{label}_PART {i} {x}")
    marker(fd,f"MPW4_{label}_END")
def run(argv,seconds=15):
    p=subprocess.run(argv,stdin=subprocess.DEVNULL,capture_output=True,timeout=seconds,
                     env={"PATH":"/usr/sbin:/usr/bin:/sbin:/bin","HOME":"/root","LANG":"C","LC_ALL":"C"})
    b=p.stdout+p.stderr;require(len(b)<=256*1024,"command-output")
    return p.returncode,b
def canonical_inventory(raw):
    rows=[]
    for line in raw.decode("ascii").splitlines():
        x=line.split("\t")
        require(len(x)==5 and x[1].isdecimal() and all(re.fullmatch(r"[a-zA-Z0-9_.+~^%-]+",z) for z in x[:4]) and x[4] in ("aarch64","noarch","(none)"),"rpm-row")
        rows.append(line)
    require(0<len(rows)<=1000 and len(rows)==len(set(rows)),"rpm-count")
    return ("\n".join(sorted(rows))+"\n").encode("ascii")
PATTERN=re.compile(r"power[_ -]?state|shutdown|poweroff|scripts-user|mpw4-owned-signed-closure|SIGTERM|Killed process|Out of memory|oom[-_ ]kill|Failed to run module|error running module|modules-final",re.I)
def relevant(raw):
    lines=[]
    for line in raw.decode("utf-8",errors="replace").splitlines():
        if PATTERN.search(line):
            clean="".join(x for x in line if ord(x)>=32 or x=="\t")[:600]
            lines.append(clean)
    return ("\n".join(lines[-120:])+"\n").encode("utf-8") if lines else b""
def tail(p,limit=512*1024):
    if not p.is_file() or p.is_symlink():return b""
    with p.open("rb") as f:
        n=p.stat().st_size;f.seek(max(0,n-limit));return f.read(limit)
def main():
    require(APPROVED_POST_INTERRUPTION_DIAGNOSTIC and os.getuid()==0 and os.uname().machine=="aarch64","diagnostic-profile")
    require({p.name for p in Path("/sys/class/net").iterdir()}=={"lo"},"diagnostic-nic")
    release=Path("/etc/os-release").read_text().splitlines()
    require("ID=fedora" in release and any(x in release for x in ('VERSION_ID="45"',"VERSION_ID=45")),"stock-fedora")
    fd=None
    for dev in ("/dev/hvc0","/dev/ttyAMA0","/dev/ttyS0"):
        if Path(dev).is_char_device():fd=os.open(dev,os.O_WRONLY|os.O_NOCTTY);break
    require(fd is not None,"serial")
    status=1
    try:
        c,b=run(["/usr/bin/rpm","-qa","--qf","%{NAME}\t%{EPOCHNUM}\t%{VERSION}\t%{RELEASE}\t%{ARCH}\n"])
        require(c==0,"rpm-inventory")
        inventory=canonical_inventory(b);frame(fd,"INTERRUPTED_RPM_INVENTORY",inventory)
        log=relevant(tail(Path("/var/log/cloud-init.log")));frame(fd,"INTERRUPTED_CLOUD_INIT_LOG",log)
        log=relevant(tail(Path("/var/log/cloud-init-output.log")));frame(fd,"INTERRUPTED_CLOUD_INIT_OUTPUT",log)
        c,b=run(["/usr/bin/journalctl","-b","-1","-u","cloud-final.service","-u","systemd-poweroff.service","--no-pager","--lines=500","-o","short-monotonic"],seconds=10)
        frame(fd,"INTERRUPTED_PRIOR_JOURNAL",relevant(b))
        marker(fd,f"MPW4_INTERRUPTED_JOURNAL_EXIT={c}")
        marker(fd,"MPW4_INTERRUPTED_DIAGNOSTIC_COMPLETE_NO_INSTALL_OR_BROWSER");status=0
    except (ValueError,OSError,UnicodeError,subprocess.SubprocessError) as e:
        msg=str(e);marker(fd,"MPW4_INTERRUPTED_DIAGNOSTIC_REFUSED "+(msg if re.fullmatch("[A-Za-z0-9_-]{1,80}",msg) else type(e).__name__))
    finally:
        os.close(fd)
    # Exact explicit completion-triggered shutdown. No cloud-init timer
    # can power off the fixture while this diagnostic is still working.
    subprocess.run(["/usr/sbin/poweroff"],stdin=subprocess.DEVNULL,capture_output=True,timeout=10,check=True)
    return status
if __name__=="__main__":raise SystemExit(main())
