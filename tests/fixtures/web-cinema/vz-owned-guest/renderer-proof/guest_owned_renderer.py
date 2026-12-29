"""Unbundled owned synthetic Chromium renderer. No remote content or TCP CDP.
Executed only after exact verified offline Fedora closure; tracked disabled.
"""
import base64,errno,hashlib,json,os,re,select,signal,socket,subprocess,time
from pathlib import Path
from owned_render_evidence import sandbox_dom,renderer_process_status,owned_dom,owned_png
APPROVED_OWNED_RENDER = False
ROOT=Path("/var/tmp/mpw4-owned-render")
BINARY=Path("/usr/lib64/chromium-browser/chromium-browser")
CARD=b'<!doctype html><meta charset="utf-8"><title>MPW4 owned fixture</title>\n<style>body{margin:0;display:grid;place-items:center;height:100vh;background:#162039;color:white;font:24px sans-serif}main{padding:32px;background:#452e73;border-radius:12px}</style>\n<main id="owned">MPW4-OWNED-RESOURCE-V1</main>'
HASH="99ea542d2eaf5616bb11189a2767bd674fc8a08e7edf01efc4fb6349ac7458d0"
PROBES=[(socket.AF_INET,("127.0.0.1",45942)),(socket.AF_INET6,("::1",45943))]
def require(ok,why):
    if not ok:raise ValueError(why)
def external_boundary():
    require({p.name for p in Path("/sys/class/net").iterdir()}=={"lo"},"guest-nic")
    require(all(line.split()[0]=="lo" for line in Path("/proc/net/route").read_text().splitlines()[1:]),"IPv4-route")
    require(all(line.split()[-1]=="lo" for line in Path("/proc/net/ipv6_route").read_text().splitlines()),"IPv6-route")
    results=[]
    for family,address in PROBES:
        with socket.socket(family,socket.SOCK_STREAM) as sock:
            sock.settimeout(1);code=sock.connect_ex(address)
        require(code==errno.ECONNREFUSED,"guest-loopback-probe")
        results.append(code)
    return results
class PipeCDP:
    def __init__(self,writefd,readfd,log):
        self.writefd=writefd;self.readfd=readfd;self.buffer=b"";self.counter=0;self.log=log
    def call(self,method,params=None,session=None,timeout=15):
        self.counter+=1;n=self.counter
        m={"id":n,"method":method,"params":params or {}}
        if session is not None:m["sessionId"]=session
        raw=json.dumps(m,separators=(",",":")).encode()+b"\0"
        require(len(raw)<32768,"CDP-send-cap")
        view=memoryview(raw)
        while view:
            count=os.write(self.writefd,view);require(count>0,"CDP-write");view=view[count:]
        deadline=time.monotonic()+timeout
        while time.monotonic()<deadline:
            require(self.log.stat().st_size<=256*1024,"browser-log-cap")
            while b"\0" in self.buffer:
                line,self.buffer=self.buffer.split(b"\0",1);obj=json.loads(line)
                if obj.get("id")==n:
                    require("error" not in obj and isinstance(obj.get("result"),dict),"CDP-response")
                    return obj["result"]
                require("id" not in obj,"unexpected-CDP-id")
            remain=deadline-time.monotonic()
            if remain<=0:break
            if select.select([self.readfd],[],[],min(remain,.25))[0]:
                b=os.read(self.readfd,65536);require(b,"CDP-eof")
                self.buffer+=b;require(len(self.buffer)<=3*1024**2,"CDP-recv-cap")
        raise TimeoutError("CDP-deadline")
    def text(self,session):
        x=self.call("Runtime.evaluate",{"expression":"document.documentElement.outerHTML","returnByValue":True},session)
        require("exceptionDetails" not in x and isinstance(x.get("result",{}).get("value"),str),"CDP-dom")
        return x["result"]["value"].encode("utf-8")
def descendants(pid):
    seen=set();todo=[pid]
    while todo:
        n=todo.pop()
        if n in seen:continue
        require(len(seen)<64,"owned-process-count")
        try:children=(Path(f"/proc/{n}/task/{n}/children")).read_text().split()
        except FileNotFoundError:continue
        seen.add(n);require(all(x.isdecimal() for x in children),"proc-children")
        todo.extend(map(int,children))
    return seen-{pid}
def renderers(pid,uid):
    # Root's guest-only observer verifies actual descendants, executable and
    # kernel status. A sandboxed renderer need not expose /proc/exe to its
    # own nonroot uid; never lower ptrace or dumpability to obtain evidence.
    request=ROOT/"renderer-observe.json";receipt=ROOT/"renderer-kernel-receipt.json"
    with request.open("x") as out:json.dump({"browserPID":pid,"uid":uid},out);out.flush();os.fsync(out.fileno())
    deadline=time.monotonic()+8
    while time.monotonic()<deadline:
        if receipt.is_file():
            require(receipt.stat().st_uid==0 and receipt.stat().st_size<=8192,"root-renderer-receipt")
            r=json.loads(receipt.read_bytes())
            require(r["browserPID"]==pid and r["uid"]==uid and 0<len(r["rendererProcesses"])<=16,"renderer-receipt")
            return r["rendererProcesses"]
        time.sleep(.1)
    raise TimeoutError("independent-renderer-observation")
def wait_dom(cdp,session,validator):
    deadline=time.monotonic()+12;last=None
    while time.monotonic()<deadline:
        raw=cdp.text(session)
        try:return validator(raw),raw
        except ValueError as e:last=e
        time.sleep(.2)
    raise ValueError("actual-render-dom-"+str(last))
def main():
    require(APPROVED_OWNED_RENDER and os.getuid()!=0 and os.getuid()==os.geteuid(),"renderer-profile")
    require(len(CARD)==300 and hashlib.sha256(CARD).hexdigest()==HASH,"owned-card")
    require(ROOT.is_dir() and ROOT.stat().st_uid==os.getuid() and BINARY.is_file(),"owned-profile")
    before=external_boundary()
    for name in ("profile","cache","config","runtime"):
        (ROOT/name).mkdir(mode=0o700)
    html=ROOT/"owned.html";html.write_bytes(CARD);html.chmod(0o400)
    # Create inherited fixed FD3/FD4 protocol channel only, no TCP port.
    cmdr,cmdw=os.pipe();resr,resw=os.pipe()
    # Reserve both target FDs as pass_fds even if an existing pipe occupied
    # one of them; duplicate the two required ends above standard FDs.
    import fcntl
    a=fcntl.fcntl(cmdr,fcntl.F_DUPFD_CLOEXEC,10);b=fcntl.fcntl(resw,fcntl.F_DUPFD_CLOEXEC,10)
    require(all(os.fstat(fd) for fd in (3,4)),"pipe-fd")
    def setup():
        os.dup2(a,3);os.dup2(b,4)
        os.close(a);os.close(b)
    env={"PATH":"/usr/bin:/bin","HOME":str(ROOT),"XDG_CACHE_HOME":str(ROOT/"cache"),
         "XDG_CONFIG_HOME":str(ROOT/"config"),"XDG_RUNTIME_DIR":str(ROOT/"runtime"),
         "LANG":"C.UTF-8","LC_ALL":"C.UTF-8"}
    args=[str(BINARY),"--headless","--no-first-run","--no-default-browser-check","--disable-background-networking",
          "--disable-component-update","--disable-sync","--remote-debugging-pipe",
          "--window-size=640,360","--force-device-scale-factor=1","--user-data-dir="+str(ROOT/"profile"),"about:blank"]
    p=None;closed=False
    log=ROOT/"browser.log"
    try:
        with log.open("xb") as out:
            p=subprocess.Popen(args,stdin=subprocess.DEVNULL,stdout=out,stderr=subprocess.STDOUT,env=env,
                               pass_fds=(3,4,a,b),preexec_fn=setup,start_new_session=True,cwd=ROOT)
            for fd in (cmdr,resw,a,b):os.close(fd)
            cdp=PipeCDP(cmdw,resr,log)
            version=cdp.call("Browser.getVersion")
            require("159.0.8154.112" in str(version.get("product","")),"stock-chromium-version")
            target=cdp.call("Target.createTarget",{"url":"about:blank"})["targetId"]
            session=cdp.call("Target.attachToTarget",{"targetId":target,"flatten":True})["sessionId"]
            require(isinstance(session,str) and 0<len(session)<128,"session")
            cdp.call("Page.enable",session=session)
            cdp.call("Page.navigate",{"url":"chrome://sandbox"},session)
            sandbox,sandbox_raw=wait_dom(cdp,session,sandbox_dom)
            cdp.call("Emulation.setDeviceMetricsOverride",{"width":640,"height":360,"deviceScaleFactor":1,"mobile":False},session)
            cdp.call("Page.navigate",{"url":html.as_uri()},session)
            dom,dom_raw=wait_dom(cdp,session,owned_dom)
            processes=renderers(p.pid,os.getuid())
            pic=cdp.call("Page.captureScreenshot",{"format":"png","fromSurface":True,"clip":{"x":0,"y":0,"width":640,"height":360,"scale":1}},session)
            data=base64.b64decode(pic["data"],validate=True)
            png=owned_png(data)
            (ROOT/"owned-render.png").write_bytes(data)
            (ROOT/"sandbox-dom.txt").write_bytes(sandbox_raw)
            (ROOT/"owned-dom.txt").write_bytes(dom_raw)
            # Fixed synthetic guest-only request, no real site or DNS.
            expression="Promise.all(['http://127.0.0.1:45942/owned-denied','http://[::1]:45943/owned-denied'].map(u=>fetch(u,{signal:AbortSignal.timeout(1000)}).then(()=>false,()=>true)))"
            res=cdp.call("Runtime.evaluate",{"expression":expression,"awaitPromise":True,"returnByValue":True},session)
            require(res.get("result",{}).get("value")==[True,True],"browser-egress-refusal")
            after=external_boundary()
            try:cdp.call("Browser.close",timeout=4)
            except (ValueError,TimeoutError):pass # Chromium may close pipe before reply; exit code below is authoritative
            require(p.wait(timeout=12)==0,"browser-clean-stop")
            try:
                os.killpg(p.pid,0)
            except ProcessLookupError:pass
            else:raise ValueError("owned-process-group-still-live")
            closed=True;require(log.stat().st_size<=256*1024,"browser-log-cap")
        print(json.dumps({"sandbox":sandbox,"rendererProcesses":processes,"ownedDOM":dom,"ownedPNG":png,
                          "guestProbeBefore":before,"guestProbeAfter":after,"browserLoopbackRefusal":[True,True],
                          "version":version["product"],"cleanStop":True,"providerRuns":0},sort_keys=True),flush=True)
    finally:
        if p is not None and p.poll() is None:
            os.killpg(p.pid,signal.SIGTERM)
            try:p.wait(timeout=3)
            except subprocess.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.wait(timeout=2)
        for fd in (cmdw,resr):
            try:os.close(fd)
            except OSError:pass
if __name__=="__main__":main()
