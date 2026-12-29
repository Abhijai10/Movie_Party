"""Normal guest-owned nonroot local PAM/logind seat + stock Weston.
No other display, external origin, capture permission or fallback backend.
"""
import json,os,pathlib,re,stat,subprocess,time
from owned_zero_capability import read_zero_status
APPROVED_VISIBLE_SESSION=False
ROOT=pathlib.Path("/var/tmp/mpw4-owned-visible-render")
SOCKET="wayland-mpw4-visible"
def need(ok,why):
    if not ok:raise ValueError(why)
def write(name,x):
    with (ROOT/name).open("x") as f:json.dump(x,f,sort_keys=True);f.write("\n");f.flush();os.fsync(f.fileno())
def main():
    uid=os.getuid()
    need(APPROVED_VISIBLE_SESSION and uid>0 and uid==os.geteuid() and ROOT.stat().st_uid==uid,"owned-nonroot-session")
    # Standard setpriv already removed inherited/ambient privileges across
    # exec. Refuse *before* Weston or Chromium if any UID/GID or cap remains.
    write("session-zero-capability.json",read_zero_status("/proc/self/status",uid,os.getgid()))

    runtime=pathlib.Path("/run/user")/str(uid);sid=os.environ.get("XDG_SESSION_ID","")
    need(os.environ.get("XDG_RUNTIME_DIR")==str(runtime) and runtime.stat().st_uid==uid and stat.S_IMODE(runtime.stat().st_mode)==0o700,"PAM-runtime")
    need(re.fullmatch(r"[A-Za-z0-9_-]{1,64}",sid) is not None,"local-logind-session")
    deadline=time.monotonic()+7;props={}
    while time.monotonic()<deadline:
        p=subprocess.run(["/usr/bin/loginctl","show-session",sid,"--property=Active","--property=Remote","--property=Seat","--property=TTY","--property=Type","--property=User"],stdin=subprocess.DEVNULL,capture_output=True,timeout=3)
        props=dict(x.split("=",1) for x in p.stdout.decode("ascii").splitlines() if "=" in x)
        if p.returncode==0 and props=={"Active":"yes","Remote":"no","Seat":"seat0","TTY":"tty7","Type":"wayland","User":str(uid)}:break
        time.sleep(.25)
    need(props=={"Active":"yes","Remote":"no","Seat":"seat0","TTY":"tty7","Type":"wayland","User":str(uid)},"active-owned-logind-seat")
    write("visible-session.json",props)
    env={"PATH":"/usr/bin:/bin","HOME":str(ROOT),"XDG_RUNTIME_DIR":str(runtime),"XDG_SESSION_TYPE":"wayland","XDG_SESSION_ID":sid,"XDG_SEAT":"seat0","XDG_VTNR":"7","LIBSEAT_BACKEND":"logind","LANG":"C.UTF-8","LC_ALL":"C.UTF-8"}
    version=subprocess.run(["/usr/bin/weston","--version"],env=env,stdin=subprocess.DEVNULL,capture_output=True,timeout=5)
    need(version.returncode==0 and b"15.0.2" in version.stdout+version.stderr,"stock-weston-version")
    need(not (runtime/SOCKET).exists(),"wayland-socket-collision")
    cfg=ROOT/"weston.ini";cfg.write_text("[core]\nrequire-input=false\nidle-time=0\nshell=kiosk-shell.so\n")
    weston=None;success=False;result=None;exit_code=None
    try:
        with (ROOT/"weston-console.log").open("xb") as output:
            weston=subprocess.Popen(["/usr/bin/weston","--backend=drm","--shell=kiosk-shell.so","--renderer=pixman","--socket="+SOCKET,"--config="+str(cfg),"--log="+str(ROOT/"weston.log")],env=env,stdin=subprocess.DEVNULL,stdout=output,stderr=subprocess.STDOUT,start_new_session=True,cwd=ROOT)
            write("weston-owner.json",{"pid":weston.pid,"uid":uid,"stockVersion":(version.stdout+version.stderr).decode("ascii").strip()})
            deadline=time.monotonic()+12
            while time.monotonic()<deadline:
                need(weston.poll() is None,"weston-process-refused")
                if (runtime/SOCKET).is_socket():break
                time.sleep(.1)
            need((runtime/SOCKET).is_socket() and (runtime/SOCKET).stat().st_uid==uid and weston.poll() is None,"owned-wayland-socket")
            with (ROOT/"visible-browser-result.log").open("xb") as browser_log:
                browser=subprocess.run(["/usr/bin/python3","/usr/local/libexec/mpw4-visible-renderer.py"],env=env,stdin=subprocess.DEVNULL,stdout=browser_log,stderr=subprocess.STDOUT,timeout=115,cwd=ROOT)
            need(browser.returncode==0,"visible-browser-refused")
            need((ROOT/"visible-browser-result.log").stat().st_size<=32768,"result-cap")
            result=json.loads((ROOT/"visible-browser-result.log").read_bytes())
            need(result["cleanStop"] and result["providerRuns"]==0 and result["ownedPNG"]["width"]==1024 and result["ownedPNG"]["height"]==640,"actual-visible-browser")
            success=True
    finally:
        if weston is not None and weston.poll() is None:
            weston.terminate()
            try:exit_code=weston.wait(timeout=8)
            except subprocess.TimeoutExpired:
                weston.kill();weston.wait(timeout=3);success=False
        elif weston is not None:
            exit_code=weston.returncode;success=False
    need(success and exit_code==0 and not (runtime/SOCKET).exists(),"weston-graceful-stop")
    write("visible-session-complete.json",{"westonCleanStop":True,"westonExit":exit_code,"localSession":props,"browser":result})
if __name__=="__main__":main()
