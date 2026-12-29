"""Independent host evidence for one owned stock633 Weston-only process diagnostic."""
import hashlib,importlib.util,json,pathlib,re,sys,stat
sys.dont_write_bytecode=True
V=pathlib.Path(__file__).resolve().parent
P=V/"visible-runtime-topology-evidence.py"
sha=lambda b:hashlib.sha256(b).hexdigest()
assert sha(P.read_bytes())=="be3d82e700a2a03824a8da1e5d72b12a5bf814ae19ff1c5ab8460d1307dbbe1b"
sp=importlib.util.spec_from_file_location("topology",P);m=importlib.util.module_from_spec(sp);sp.loader.exec_module(m)
def require(ok,why):
 if not ok:raise ValueError(why)
def validate_process(x):
 require(isinstance(x,dict) and set(x)=={"pid","serviceMainPID","expectedUID","expectedGID","starttime","verifiedAncestry","verifiedExecutable","status","file","strictUID","strictEffectiveCapabilitiesZero"},"process-schema")
 require(all(type(x[k])==int and 0<x[k]<2**31 for k in ("pid","serviceMainPID","expectedUID","expectedGID")) and x["pid"]!=x["serviceMainPID"] and isinstance(x["starttime"],str) and x["starttime"].isdigit(),"bounded-owner-pid")
 require(x["verifiedAncestry"] is True and x["verifiedExecutable"]=="/usr/bin/weston","verified-exact-owner")
 values=x["status"]
 keys={"Uid","Gid","CapInh","CapPrm","CapEff","CapBnd","CapAmb","NoNewPrivs","Seccomp","Seccomp_filters","PPid"}
 require(isinstance(values,dict) and set(values)==keys and all(isinstance(v,str) for v in values.values()),"status-schema")
 require(all(re.fullmatch(r"\d+(?:\s+\d+){3}",values[k]) for k in ("Uid","Gid")) and
         all(re.fullmatch(r"[0-9a-f]{16}",values[k]) for k in ("CapInh","CapPrm","CapEff","CapBnd","CapAmb")) and
         all(values[k].isdigit() for k in ("NoNewPrivs","Seccomp","Seccomp_filters","PPid")),"status-values")
 f=x["file"];require(isinstance(f,dict) and set(f)=={"uid","gid","mode","securityCapabilityHex"} and f["uid"]==0 and isinstance(f["mode"],str) and re.fullmatch(r"0o[0-7]{6}",f["mode"]) is not None and stat.S_ISREG(int(f["mode"],8)),"file-identity")
 require(f["securityCapabilityHex"] is None or isinstance(f["securityCapabilityHex"],str) and len(f["securityCapabilityHex"])<=128 and re.fullmatch(r"(?:[0-9a-f]{2})+",f["securityCapabilityHex"]) is not None,"file-capability-shape")
 uid_ok=values["Uid"].split()==[str(x["expectedUID"])]*4;cap_ok=values["CapEff"]=="0000000000000000"
 require(x["strictUID"] is uid_ok and x["strictEffectiveCapabilitiesZero"] is cap_ok,"strict-criterion-recomputation")
 return {"strictNonrootWeston":uid_ok and cap_ok,"uidMatches":uid_ok,"capsEffectiveZero":cap_ok,"rawOwnerProcess":x}
def parse(raw,physical,expected633):
 require(physical and len(raw)<=1048576+65536,"physical-clean-stop")
 lines=raw.decode("utf-8",errors="replace").splitlines()
 require(not any(l.startswith("MPW4_WCD_REFUSAL") for l in lines),"guest-refusal")
 pos=-1
 def data(label,cap):
  nonlocal pos
  b,lo,hi=m.frame(lines,label,cap);require(pos<lo<=hi,"frame-order/"+label);pos=hi;return b
 inv=data("WCD_STOCK633",128*1024);require(sha(expected633)==m.EXACT633_SHA and inv==expected633 and len(m.read_rows(inv,633))==633,"exact-stock633")
 require(not data("WCD_RPM_VERIFY",65536),"stock-integrity")
 topology=json.loads(data("WCD_DRM_PRE",4096));require(m.drm_valid(topology,False),"actual-topology")
 proof=validate_process(json.loads(data("WCD_OWNED_PROCESS",16384)))
 s=json.loads(data("WCD_SESSION_COMPLETE",8192));uid=str(proof["rawOwnerProcess"]["expectedUID"])
 require(s=={"westonCleanStop":True,"westonExit":0,"localSession":{"Active":"yes","Remote":"no","Seat":"seat0","TTY":"tty7","Type":"wayland","User":uid},"browserRuns":0},"normal-owned-session-stop")
 log=data("WCD_WESTON_LOG",131072);require(len(log)>0,"stock-Weston-log")
 marker="MPW4_WCD_READONLY_PROCESS_COMPLETE";require(lines.count(marker)==1 and lines.index(marker)>pos,"diagnostic-completion")
 return {"diagnosticComplete":True,"stock633Unchanged":True,"browserRuns":0,"nativeViewCreated":False,"providerRuns":0,"visibleProofAccepted":False,"stockDRM":topology,"westonLogSHA256":sha(log),"westonLogBytes":len(log),**proof,"westonLogs":log}
