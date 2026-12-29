import pathlib,hashlib,json,ast,re,copy,sys
V=pathlib.Path(__file__).resolve().parent
sys.path.insert(0,str(V))
from owned_zero_capability import zero_status
sha=lambda b:hashlib.sha256(b).hexdigest()
def load(name,fn,hash,scope):
 b=(V/name).read_bytes();assert sha(b)==hash
 f=next(x for x in ast.parse(b).body if isinstance(x,ast.FunctionDef) and x.name==fn)
 exec(compile(ast.Module(body=[f],type_ignores=[]),name,"exec"),scope);return scope[fn]
host_name="visible-runtime-zero-caps-evidence.py";host_hash="0c31001e53d5e764d03befc737558446f9fac40617735fabcc1b30f03f0034ed"
host=load(host_name,"zero_valid",host_hash,{});stock=load(host_name,"stock_setpriv_valid",host_hash,{})
# Exact prior diagnostic receipt is the regression red, not a new call.
d=V/"actual-owned-diagnostic-observations.json"
raw=d.read_bytes();assert sha(raw)=="35ad02d9360f592f7fd123ab2834cefae03cfc6504017800be35f67fa7a1ff31"
r=json.loads(raw)["weston"]
assert r["originalReceiptSHA256"]=="180488e22631f65513975d10b01b3de085b7fcb581d61583bb08eac7f2f668fd"
assert r["diagnosticComplete"] and not r["strictNonrootWeston"] and r["uidMatches"] and not r["capsEffectiveZero"]
fields=r["rawOwnerProcess"]["status"];uid=r["rawOwnerProcess"]["expectedUID"];gid=r["rawOwnerProcess"]["expectedGID"]
def status(x):return "".join(k+":\t"+v+"\n" for k,v in x.items()).encode()
def deny(f,label):
 try:f()
 except (ValueError,UnicodeError):checks.append(label)
 else:raise AssertionError(label)
checks=[]
deny(lambda:zero_status(status(fields),uid,gid),"actual PAM ambient capability red")
caps=("CapInh","CapPrm","CapEff","CapAmb");good=dict(fields);good.update({k:"0000000000000000" for k in caps})
# Synthetic expected post-drop tuple only; no actual setpriv execution here.
x=zero_status(status(good),uid,gid);assert host(x,uid,gid);checks.append("synthetic post-drop zero positive")
for k in caps:
 y=dict(good);y[k]="0000000800000000";deny(lambda:zero_status(status(y),uid,gid),"guest rejects "+k)
 z=copy.deepcopy(x);z["capabilitySets"][k]=y[k];assert not host(z,uid,gid);checks.append("host rejects "+k)
for k in ("Uid","Gid"):
 y=dict(good);y[k]="0\t0\t0\t0";deny(lambda:zero_status(status(y),uid,gid),"guest rejects "+k)
 z=copy.deepcopy(x);z[k.lower()]=[0]*4;assert not host(z,uid,gid);checks.append("host rejects "+k)
for k in caps:
 y=dict(good);del y[k];deny(lambda:zero_status(status(y),uid,gid),"guest missing "+k)
deny(lambda:zero_status(status(good)+b"CapEff: 0000000000000000\n",uid,gid),"duplicate capability field")
deny(lambda:zero_status(b"x"*16385,uid,gid),"status byte cap")
assert not host(x,0,gid) and not host(x,uid,0);checks.append("host no root")
valid={"package":"util-linux-core","version":"2.42.4","release":"1.fc45","arch":"aarch64","nonSetID":True,"noFileCapability":True,"verifiedInstalled":True}
assert stock(valid);checks.append("stock owner positive")
for k,bad in [("package","busybox"),("version","unknown"),("release","other"),("arch","x86_64"),("nonSetID",False),("noFileCapability",False),("verifiedInstalled",False)]:
 y=copy.deepcopy(valid);y[k]=bad;assert not stock(y);checks.append("stock rejects "+k)
s=(V/"guest-visible-orchestrator-zero-caps-disabled.py").read_text();t=(V/"guest-visible-session-zero-caps-disabled.py").read_text()
assert sha(s.encode())=="90eb58b378196dd40cca8a4b0df4eb239688d4029b56efdef158433aaec0e7d0" and sha(t.encode())=="1655e044b1b52aec3b5c62e7981e303ac4f3dd284a9d644ec54c268d5bcf3545"
assert '"/usr/bin/setpriv","--ambient-caps=-all","--inh-caps=-all","--","/usr/bin/python3","/usr/local/libexec/mpw4-visible-session.py"]' in s
assert "--bounding-set" not in s and "--no-new-privs" not in s and "--reuid" not in s and "--regid" not in s
assert t.index('write("session-zero-capability.json"')<t.index('weston=subprocess.Popen')<t.index('browser=subprocess.run')
assert s.index('frame("VIS_SETPRIV_STOCK"')<s.index('service=subprocess.Popen')<s.index('weston_caps=owned_zero')
checks.append("exact removal-only ordering")
print(json.dumps({"passed":len(checks),"checks":checks,"actualPriorRed":True,"syntheticExpectedGreen":True,"actualSetprivRun":False,"guestOrProviderRuns":0},sort_keys=True))
