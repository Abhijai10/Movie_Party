"""Pure synthetic regression, exact saved stock observation; no guest runs."""
import ast,copy,hashlib,json,pathlib,re,tempfile,types
V=pathlib.Path(__file__).resolve().parent
sha=lambda b:hashlib.sha256(b).hexdigest()
def need(ok,label):
 if not ok:raise ValueError(label)
def load_function(source,name,scope,expected):
 raw=source.read_bytes();assert sha(raw)==expected
 f=next(n for n in ast.parse(raw).body if isinstance(n,ast.FunctionDef) and n.name==name)
 exec(compile(ast.Module(body=[f],type_ignores=[]),source.name,"exec"),scope)
 return scope[name]
old=V/"guest-visible-orchestrator-disabled.py"
new=V/"guest-visible-orchestrator-topology-disabled.py"
parser=V/"visible-runtime-topology-evidence.py"
R=V/"actual-owned-diagnostic-observations.json"
raw=R.read_bytes();assert sha(raw)=="35ad02d9360f592f7fd123ab2834cefae03cfc6504017800be35f67fa7a1ff31"
doc=json.loads(raw)["drm"];assert doc["originalReceiptSHA256"]=="a08ea381647c2641b37d4b782367ea503dd7b83712645f8603ea4e4db0ac22ee"
v=doc["actualReport"]
assert doc["diagnosticComplete"] and doc["physicalCleanStockRun"] and doc["stock633Unchanged"] and doc["category"]=="NO_VIRTIO_GPU_DRM_CARD"
assert v["drm"]["cards"][0]["driver"]=="virtio-pci" and v["drm"]["cards"][0]["device"]=="0000:00:08.0"
assert v["virtioGPU"]["gpu"][0]["device"]=="0x0010" and v["virtioGPU"]["gpu"][0]["driver"]=="virtio_gpu" and v["gpuModuleLoaded"]
assert "1024x640" in v["drm"]["connectors"][0]["modes"]
fn=load_function(new,"drm",{"pathlib":pathlib,"re":re,"need":need},"5c5d2f1276f9a44ad11e861841580251233bee48b1a04bd3d471f924e106b32b")
validate=load_function(parser,"drm_valid",{"re":re},"be3d82e700a2a03824a8da1e5d72b12a5bf814ae19ff1c5ab8460d1307dbbe1b")
def denied(f,label):
 try:f()
 except (ValueError,OSError):return
 raise AssertionError("unexpected admission:"+label)
def field(base,name,text):(base/name).write_text(text+"\n")
def retarget(p,target):p.unlink();p.symlink_to(target)
def topology(root):
 pci=root/"devices/pci0000:00/0000:00:08.0";pci.mkdir(parents=True)
 child=pci/"virtio3";child.mkdir()
 card=pci/"drm/card0";card.mkdir(parents=True)
 conn=card/"card0-Virtual-1";conn.mkdir()
 host=root/"bus/pci/drivers/virtio-pci";host.mkdir(parents=True)
 drv=root/"bus/virtio/drivers/virtio_gpu";drv.mkdir(parents=True)
 for directory in ("bus/pci/devices","bus/virtio/devices","class/drm","module/virtio_gpu"):(root/directory).mkdir(parents=True)
 for p,t in [(pci/"driver",host),(child/"driver",drv),(root/"bus/pci/devices"/pci.name,pci),(root/"bus/virtio/devices/virtio3",child),(root/"class/drm/card0",card),(card/"device",pci),(root/"class/drm/card0-Virtual-1",conn)]:p.symlink_to(t)
 field(pci,"vendor","0x1af4");field(pci,"device","0x1050");field(child,"vendor","0x1af4");field(child,"device","0x0010")
 field(conn,"status","connected");field(conn,"enabled","enabled");field(conn,"modes","\n".join(v["drm"]["connectors"][0]["modes"]))
 block=pci/"virtio1";block.mkdir();field(block,"device","0x0002");(root/"bus/virtio/devices/virtio1").symlink_to(block)
 return {"root":root,"pci":pci,"child":child,"card":card,"conn":conn,"drv":drv,"host":host}
def with_fixture(action):
 with tempfile.TemporaryDirectory(dir=V,prefix="owned-drm-pure-") as name:return action(topology(pathlib.Path(name)/"synthetic-sys"))
def truth(x):
 oldfn=load_function(old,"drm",{"pathlib":types.SimpleNamespace(Path=lambda path:x["root"]/path.removeprefix("/sys/")),"re":re,"need":need},"4cdb42f9b21a83a2492c7955bb82ba37f8662cc1f76c9b579b89e135a4f21561")
 denied(oldfn,"old observed topology")
 new=fn(x["root"]);assert validate(new,True)
 assert new["topology"]["pciAddress"]==v["drm"]["cards"][0]["device"] and new["topology"]["virtioDevice"]==v["virtioGPU"]["gpu"][0]["name"]
 return new
good=with_fixture(truth);checks=["actual-observed-old-red/new-green canonical model"]
def other(x):
 node=x["root"]/"devices/other/virtio3";node.mkdir(parents=True)
 field(node,"device","0x0010");field(node,"vendor","0x1af4");(node/"driver").symlink_to(x["drv"])
 retarget(x["root"]/"bus/virtio/devices/virtio3",node)
def duplicate(x):
 n=x["pci"]/"virtio4";n.mkdir();field(n,"device","0x0010");field(n,"vendor","0x1af4");(n/"driver").symlink_to(x["drv"])
 (x["root"]/"bus/virtio/devices/virtio4").symlink_to(n)
def extra_conn(x):
 n=x["card"]/"card0-Virtual-2";n.mkdir();field(n,"status","connected");field(n,"enabled","enabled");field(n,"modes","1024x640");(x["root"]/"class/drm/card0-Virtual-2").symlink_to(n)
def extra_card(x):(x["root"]/"class/drm/card1").symlink_to(x["card"])
def parent_driver(x):retarget(x["pci"]/"driver",x["drv"])
def child_driver(x):retarget(x["child"]/"driver",x["host"])
def module_missing(x):(x["root"]/"module/virtio_gpu").rmdir()
def unexpected_conn_parent(x):
 c=x["root"]/"devices/alien/card0-Virtual-1";c.mkdir(parents=True);field(c,"status","connected");field(c,"enabled","enabled");field(c,"modes","1024x640");retarget(x["root"]/"class/drm/card0-Virtual-1",c)
def wrong_index(x):retarget(x["root"]/"bus/pci/devices"/x["pci"].name,x["child"])
mutations=[("unrelated GPU child",other),("duplicate GPU",duplicate),("duplicate connector",extra_conn),("duplicate card",extra_card),("wrong PCI parent driver",parent_driver),("wrong GPU child driver",child_driver),("missing loaded module",module_missing),("unrelated connector",unexpected_conn_parent),("wrong PCI canonical index",wrong_index),("wrong PCI vendor",lambda x:field(x["pci"],"vendor","0x1234")),("wrong PCI device",lambda x:field(x["pci"],"device","0x1040")),("wrong child vendor",lambda x:field(x["child"],"vendor","0x1234")),("wrong virtio device",lambda x:field(x["child"],"device","0x0002")),("missing exact mode",lambda x:field(x["conn"],"modes","1024x768")),("disconnected",lambda x:field(x["conn"],"status","disconnected"))]
for label,mutate in mutations:
 def neg(x):mutate(x);denied(lambda:fn(x["root"]),label)
 with_fixture(neg);checks.append(label)
for key,value in [("pciVendor","ffff"),("pciDevice","1051"),("pciDriver","virtio_gpu"),("virtioDevice","bad"),("virtioID","0002"),("virtioVendor","ffff"),("virtioDriver","virtio-pci"),("canonicalParent",False),("stockModuleLoaded",False)]:
 bad=copy.deepcopy(good);bad["topology"][key]=value;assert not validate(bad,True);checks.append("host rejects "+key)
for key,value in [("connector","card1-Virtual-1"),("status","disconnected"),("enabled","disabled"),("modePresent",False)]:
 bad=copy.deepcopy(good);bad["connectors"][0][key]=value;assert not validate(bad,True);checks.append("host rejects "+key)
print(json.dumps({"checks":checks,"passed":len(checks),"observedModel":good,"guestOrSysfsOperations":False,"actualCanonicalProofRequired":True},sort_keys=True))
