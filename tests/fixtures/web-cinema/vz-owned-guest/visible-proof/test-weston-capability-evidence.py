import ast,pathlib,re,copy,stat,json,hashlib
V=pathlib.Path(__file__).resolve().parent
def req(ok,why):
 if not ok:raise ValueError(why)
def load(file,name,sha,scope):
 b=(V/file).read_bytes();assert hashlib.sha256(b).hexdigest()==sha
 f=next(x for x in ast.parse(b).body if isinstance(x,ast.FunctionDef) and x.name==name)
 exec(compile(ast.Module(body=[f],type_ignores=[]),file,"exec"),scope);return scope[name]
guest=load("guest-weston-capability-orchestrator-checked-disabled.py","process_status","138ea4ace9b632951ffbc48b670c5d93e54ace06aafbcff9bfa75573d9f4c69e",{"re":re,"need":req})
host=load("weston-capability-evidence.py","validate_process","c35a17979e612ac9ba0cfff3ed66ce4c75853aba53cee336a7b26e44a497da9f",{"re":re,"stat":stat,"require":req})
values={"Uid":"1001\t1001\t1001\t1001","Gid":"1001\t1001\t1001\t1001","CapInh":"0000000000000000","CapPrm":"0000000000000000","CapEff":"0000000000000000","CapBnd":"000001ffffffffff","CapAmb":"0000000000000000","NoNewPrivs":"0","Seccomp":"0","Seccomp_filters":"0","PPid":"811"}
def report(v):return "".join(k+":\t"+w+"\n" for k,w in v.items()).encode()
assert guest(report(values))==values
x={"pid":821,"serviceMainPID":811,"expectedUID":1001,"expectedGID":1001,"starttime":"123445","verifiedAncestry":True,"verifiedExecutable":"/usr/bin/weston","status":values,"file":{"uid":0,"gid":0,"mode":"0o100755","securityCapabilityHex":None},"strictUID":True,"strictEffectiveCapabilitiesZero":True}
assert host(x)["strictNonrootWeston"];passed=["valid strict"]
for k,val,strict in [("Uid","1001 0 1001 1001","strictUID"),("CapEff","0000000000000001","strictEffectiveCapabilitiesZero")]:
 y=copy.deepcopy(x);y["status"][k]=val;y[strict]=False
 assert guest(report(y["status"]))==y["status"] and not host(y)["strictNonrootWeston"];passed.append("diagnose actual failed "+k)
 y[strict]=True
 try:host(y)
 except ValueError:passed.append("reject false green "+k)
 else:raise AssertionError(k)
def deny(f,label):
 try:f()
 except (ValueError,KeyError,UnicodeError):passed.append(label)
 else:raise AssertionError(label)
for k,val in [("Uid","1001 1001"),("CapEff","garbage"),("CapBnd","0"),("Seccomp_filters","bad")]:
 y=dict(values);y[k]=val;deny(lambda:guest(report(y)),k+" malformed")
y=dict(values);del y["CapEff"];deny(lambda:guest(report(y)),"missing caps")
deny(lambda:guest(b"a"*20000),"byte bound")
for k,val in [("verifiedAncestry",False),("verifiedExecutable","/usr/bin/other"),("expectedUID",0),("serviceMainPID",821)]:
 y=copy.deepcopy(x);y[k]=val;deny(lambda:host(y),"wrong "+k)
print(json.dumps({"passed":len(passed),"checks":passed,"realProcessInspected":False,"guardWeakened":False},sort_keys=True))
