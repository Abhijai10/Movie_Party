"""Independent host classification. Guest synthetic graphical proof and own
public native-view cache evidence are separate; never infer provider support."""
import hashlib,json,pathlib,re,sys
sys.dont_write_bytecode=True
V=pathlib.Path(__file__).resolve().parent
R=V.parent/"inventory-proof"
sha=lambda b:hashlib.sha256(b).hexdigest()
EXACT633_SHA="fc72a438b097b4147152586b24b96a498d3dde8893e7e3918aaeb86b091fe925"
assert sha((R/"inventory_evidence.py").read_bytes())=="3437e9a5d04abdf9bc04ef60c1bb362d48b8849f2421fb0ad27ab7a2eb66262c"
sys.path.insert(0,str(R))
from inventory_evidence import frame
from guest_signed_closure import read_rows
SANDBOX={"stockNamespace":True,"pidNamespace":True,"networkNamespace":True,"seccompBPF":True,"seccompTSYNC":True,"overall":True}
RENDERER={"sameNonrootUID":True,"noNewPrivs":True,"seccompFilter":True,"effectiveCapabilitiesZero":True,"nestedPIDNamespace":True}
def req(ok,why):
    if not ok:raise ValueError(why)
def digest(d):return isinstance(d,str) and re.fullmatch(r"[0-9a-f]{64}",d) is not None
def drm_valid(x,enabled):
    if not isinstance(x,dict) or set(x)!={"driver","card","connectors","topology"}:return False
    card=x["card"];top=x["topology"];c=x["connectors"]
    if not isinstance(card,str) or re.fullmatch(r"card\d+",card) is None or x["driver"]!="virtio_gpu":return False
    if not isinstance(top,dict) or set(top)!={"pciAddress","pciVendor","pciDevice","pciDriver","virtioDevice","virtioID","virtioVendor","virtioDriver","canonicalParent","stockModuleLoaded"}:return False
    if not isinstance(top["pciAddress"],str) or not re.fullmatch(r"[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]",top["pciAddress"]):return False
    if not isinstance(top["virtioDevice"],str) or not re.fullmatch(r"virtio\d+",top["virtioDevice"]):return False
    if any(top[k]!=v for k,v in {"pciVendor":"1af4","pciDevice":"1050","pciDriver":"virtio-pci","virtioID":"0010","virtioVendor":"1af4","virtioDriver":"virtio_gpu"}.items()):return False
    if top["canonicalParent"] is not True or top["stockModuleLoaded"] is not True:return False
    return (isinstance(c,list) and len(c)==1 and isinstance(c[0],dict) and set(c[0])=={"connector","status","enabled","modePresent"}
            and isinstance(c[0]["connector"],str) and re.fullmatch(re.escape(card)+r"-[A-Za-z0-9_.-]{1,64}",c[0]["connector"]) is not None
            and c[0]["status"]=="connected" and c[0]["modePresent"] is True
            and c[0]["enabled"] in ("enabled","disabled") and (not enabled or c[0]["enabled"]=="enabled"))
def zero_valid(x,uid,gid):
    return (type(uid)==int and uid>0 and type(gid)==int and gid>0 and isinstance(x,dict)
            and set(x)=={"uid","gid","capabilitySets"} and x["uid"]==[uid]*4 and x["gid"]==[gid]*4
            and all(type(v)==int for v in x["uid"]+x["gid"])
            and x["capabilitySets"]=={k:"0000000000000000" for k in ("CapInh","CapPrm","CapEff","CapAmb")})
def stock_setpriv_valid(x):
    return (isinstance(x,dict) and set(x)=={"package","version","release","arch","nonSetID","noFileCapability","verifiedInstalled"}
            and x["package"] in ("util-linux","util-linux-core") and x["version"]=="2.42.4"
            and x["release"]=="1.fc45" and x["arch"]=="aarch64"
            and all(x[k] is True for k in ("nonSetID","noFileCapability","verifiedInstalled")))
def parse(serial,clean,expected633):
    req(len(serial)<=1048576+65536 and clean,"physical-guest-stop")
    lines=serial.decode("utf-8",errors="replace").splitlines()
    req(not any(x.startswith("MPW4_VIS_REFUSAL") or x.startswith("MPW4_VIS_FAILURE_") for x in lines),"guest-refusal")
    frames={};pos=-1
    def data(label,cap=192*1024):
        nonlocal pos
        b,lo,hi=frame(lines,label,cap);req(pos<lo<=hi,"frame-order:"+label);pos=hi
        frames[label]={"bytes":len(b),"sha256":sha(b)};return b
    def mark(v):
        nonlocal pos
        req(lines.count(v)==1 and lines.index(v)>pos,"marker-order:"+v);pos=lines.index(v)
    actual=data("VIS_STOCK633");req(sha(expected633)==EXACT633_SHA and actual==expected633 and len(read_rows(actual,633))==633,"exact633")
    req(not data("VIS_RPM_VERIFY"),"stock-integrity")
    before=json.loads(data("VIS_DRM_PRE"));req(drm_valid(before,False),"stock-drm")
    setpriv=json.loads(data("VIS_SETPRIV_STOCK"));req(stock_setpriv_valid(setpriv),"verified-stock-setpriv")
    observed=json.loads(data("VIS_KERNEL_RENDERERS"));uid=observed["uid"];statuses=observed["rendererProcesses"]
    req(type(uid)==int and uid>0 and type(observed["browserPID"])==int and 0<len(statuses)<=16 and all(x==RENDERER for x in statuses),"stock-renderer-kernel")
    gid=observed["gid"];req(all(zero_valid(observed[k],uid,gid) for k in ("sessionCapability","westonCapability","browserCapability")),"all-owned-session-compositor-browser-zero-capability")

    shown=json.loads(data("VIS_ACTUAL_GUEST_OUTPUT"))
    req(shown["sandbox"]==SANDBOX and drm_valid(shown["drm"],True),"actual-enabled-drm-and-sandbox")
    req(shown["drm"]["card"]==before["card"] and shown["drm"]["topology"]==before["topology"] and shown["drm"]["connectors"][0]["connector"]==before["connectors"][0]["connector"],"same-verified-DRM-identity")
    req(shown["logind"]=={"Active":"yes","Remote":"no","Seat":"seat0","TTY":"tty7","Type":"wayland","User":str(uid)},"normal-active-nonroot-seat")
    pic=shown["ownedPNG"];dom=shown["ownedDOM"];z=shown["probes"]
    req(pic["width"]==1024 and pic["height"]==640 and pic["ownedBackgroundPixels"]>=163840 and pic["ownedCardPixels"]>=6553 and pic["nearWhiteTextPixels"]>=8 and digest(pic["sha256"]) and dom["ownedMarker"]=="MPW4-OWNED-RESOURCE-V1" and digest(dom["sha256"]),"actual-owned-frame")
    req(z["guestProbeBefore"]==z["guestProbeAfter"]==[111,111] and z["browserLoopbackRefusal"]==[True,True] and "159.0.8154.112" in z["version"],"no-egress")
    mark("MPW4_VISIBLE_READY_FOR_VIEW")
    complete=json.loads(data("VIS_SESSION_COMPLETE"));browser=complete["browser"]
    req(complete["westonCleanStop"] is True and complete["westonExit"]==0 and browser["cleanStop"] is True and browser["providerRuns"]==0 and browser["rendererProcesses"]==statuses and complete["localSession"]==shown["logind"] and all(browser[k]==shown[k] for k in ("ownedPNG","ownedDOM","sandbox")),"actual-clean-stock-session")
    req(bool(data("VIS_WESTON_LOG",131072)),"weston-log")
    mark("MPW4_VISIBLE_SYNTHETIC_GUEST_COMPLETE")
    # Physical view proof is separate from guest-renderer proof.
    raw_result=[re.fullmatch(r"OWNED_VISIBLE_VZ_RESULT started=true cleanStop=true serialBound=true viewPrepared=(true|false) viewShown=(true|false) offscreenVerified=(true|false) ownViewVerified=(true|false)",x) for x in lines]
    results=[x for x in raw_result if x]
    req(len(results)==1,"native-view-result")
    prepared,visible,offscreen,claimed=[x=="true" for x in results[0].groups()]
    req(prepared and lines.count("OWNED_VISIBLE_VIEW_CREATED size=640x400 noInput=true")==1,"sole-native-view")
    req(lines.count("OWNED_VISIBLE_VIEW_SHOWN size=640x400 noInput=true")==int(visible),"sole-opt-in-window")
    matching=[]
    for l in lines:
        m=re.fullmatch(r"OWNED_VISIBLE_(OFFSCREEN|VIEW)_SAMPLE index=(\d+) verified=true width=(\d+) height=(\d+) bg=(\d+) card=(\d+) center=(\d+) corners=(\d+) ownViewSHA256=([0-9a-f]{64})",l)
        if m:
            index,w,h,bg,card,center,corners=map(int,m.groups()[1:8])
            req(0<index<=5 and 0<w<=2048 and 0<h<=1280 and bg>=180 and card>=8 and center>=6 and corners==4,"native-own-pixels")
            matching.append({"mode":m[1],"index":index,"width":w,"height":h,"background":bg,"card":card,"centerCard":center,"corners":corners,"ownViewSHA256":m[9]})
    req(claimed==bool(matching) and len(matching)<=1,"native-own-view-claim")
    req(not offscreen or (claimed and not visible and matching[0]["mode"]=="OFFSCREEN"),"offscreen-first")
    if claimed and not offscreen:req(visible and matching[0]["mode"]=="VIEW","native-shown-pixels")
    return {"guestActualDRMWaylandSandboxRender":True,"guestInventory633Unchanged":True,"normalNonrootLogind":True,"setprivStockVerified":setpriv,"actualZeroCapability":{"session":observed["sessionCapability"],"weston":observed["westonCapability"],"browser":observed["browserCapability"]},"rendererKernelVerifiedCount":len(statuses),"guestOutput":shown,"westonCleanStop":True,"frames":frames,"nativeViewPrepared":prepared,"nativeWindowShown":visible,"nativeOwnViewCacheVerified":claimed,"nativeOffscreenVerified":offscreen,"ownViewEvidence":matching,"visibleOwnedProofAccepted":claimed,"providerRuns":0,"genericProviderActivated":False,"noOtherAppCapture":True}
