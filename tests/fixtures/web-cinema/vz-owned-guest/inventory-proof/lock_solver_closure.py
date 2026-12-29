"""Bounded exact RPM closure for the reviewed owned Fedora guest solver.
No network, RPM execution or installation. A lock is not RPM signature proof.
"""
import collections,hashlib,json,os,re,stat,sys,xml.etree.ElementTree as ET
from pathlib import Path
from compression import zstd

PROVENANCE="9767bd9e28795edf7ca5783d06381304e55feba5d03be08993c8fd8394892f8a"
PRIMARY="0acac7687824c5f602ff25e16132e6af79f656f56ff8c60ba038bd9dcdf2e261"
SOLVER="e55a57a75f29273f17e4e841ba6f76096351c5d70c005b9ed67c3e98f7aa5c04"
BASES={"base":"https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Everything/aarch64/os/",
       "updates":"https://dl.fedoraproject.org/pub/fedora/linux/updates/45/Everything/aarch64/"}
TARGET=("chromium","0","159.0.8154.112","1.fc45","aarch64")
OLD_NAMES={"libldb","libtevent","samba-common","samba-core-libs","samba-ndr-libs"}
SAFE_NAME=r"[A-Za-z0-9_.+-]+"
SAFE_EVR=r"[A-Za-z0-9_.+~^%-]+"
SIZE=r"\d+(?:\.\d+)?\s+(?:B|KiB|MiB|GiB)"
P_ROW=re.compile(rf"^ ({SAFE_NAME})\s+(aarch64|noarch)\s+(\d+):({SAFE_EVR})-({SAFE_EVR})\s+mpw4-(base|updates)\s+{SIZE}$")
P_OLD=re.compile(rf"^   replacing ({SAFE_NAME})\s+(aarch64|noarch)\s+(\d+):({SAFE_EVR})-({SAFE_EVR})\s+[0-9a-f]{{32}}\s+{SIZE}$")
def require(ok,why):
    if not ok:raise ValueError(why)
def stable(s):
    # A permitted read may advance atime. Integrity identity is inode/device,
    # metadata and size, and modification/change times, not read access time.
    return (s.st_dev,s.st_ino,s.st_mode,s.st_nlink,s.st_uid,s.st_gid,s.st_size,s.st_mtime_ns,s.st_ctime_ns)
def sha(p):
    s=p.lstat();require(stat.S_ISREG(s.st_mode) and s.st_nlink==1 and p.resolve()==p,"input identity")
    with os.fdopen(os.open(p,os.O_RDONLY|os.O_NOFOLLOW),"rb") as f:
        require(stable(os.fstat(f.fileno()))==stable(s),"input changed")
        h=hashlib.file_digest(f,"sha256").hexdigest()
        require(stable(os.fstat(f.fileno()))==stable(s),"input changed")
    require(stable(p.lstat())==stable(s),"input changed")
    return h
def checked_json(p,wanted):
    require(sha(p)==wanted,"receipt hash")
    return json.loads(p.read_bytes())
def parse_inventory(raw):
    require(0<len(raw)<=131072,"inventory bytes")
    out=[]
    for row in raw.decode("ascii").splitlines():
        v=tuple(row.split("\t"));require(len(v)==5,"inventory columns");out.append(v)
    require(len(out)==len(set(out))==442 and out==sorted(out),"inventory exact 442 canonical")
    return set(out)
def identity(m):return (m[1],m[3],m[4],m[5],m[2])

def parse_plan(raw,inventory):
    require(0<len(raw)<=262144,"solver bytes")
    lines=raw.decode("ascii").splitlines()
    require(lines[:2]==["Updating and loading repositories:","Repositories loaded."] and
            lines[2].split()==["Package","Arch","Version","Repository","Size"],"solver header")
    require(lines[-8:]==["Transaction Summary:"," Installing:       180 packages"," Upgrading:          5 packages",
            " Replacing:          5 packages","","Total size of inbound packages is 272 MiB. Need to download 272 MiB.",
            "After this operation, 859 MiB extra will be used (install 866 MiB, remove 7 MiB).",
            "Operation aborted by the user."],"exact transaction summary")
    labels=["Upgrading:","Installing:","Installing dependencies:"];stage=-1;rows={};old=set();pending=None
    for line in lines[3:-8]:
        if line in labels:
            require(pending is None and stage+1<len(labels) and line==labels[stage+1],"unexpected stage")
            stage+=1;continue
        if line=="":
            require(stage==2 and pending is None,"unexpected empty row")
            continue
        if pending is not None:
            m=P_OLD.fullmatch(line);require(m is not None,"missing exact replacement")
            previous=identity(m);require(previous in inventory and previous[0]==pending[0] and previous[4]==pending[4] and previous not in old,"wrong replacement")
            rows[pending]["replaces"]=list(previous);old.add(previous);pending=None;continue
        m=P_ROW.fullmatch(line);require(m is not None and stage in (0,1,2),"unexpected transaction row")
        ident=identity(m);require(ident not in rows and ident not in inventory,"duplicate or preinstalled inbound")
        action="upgrade" if stage==0 else ("target" if stage==1 else "dependency")
        require(action!="target" or ident==TARGET,"unexpected target")
        require(action!="upgrade" or ident[0] in OLD_NAMES,"unapproved upgrade")
        if action!="upgrade":require(not any(x[0]==ident[0] and x[4]==ident[4] for x in inventory),"unexpected installed identity collision")
        rows[ident]={"action":action,"repo":m[6]}
        if action=="upgrade":pending=ident
    require(stage==2 and pending is None and len(rows)==185 and len(old)==5 and {x[0] for x in old}==OLD_NAMES,"exact closure counts")
    require(collections.Counter(x["action"] for x in rows.values())=={"upgrade":5,"target":1,"dependency":179},"exact action counts")
    return rows

class Reader:
    def __init__(self,stream,limit):
        self.stream=stream;self.limit=limit;self.count=0;self.h=hashlib.sha256();self.tail=b""
    def read(self,n=-1):
        require(0<n<=65536,"XML unbounded read")
        data=self.stream.read(min(n,self.limit-self.count+1));self.count+=len(data)
        require(self.count<=self.limit,"XML bytes")
        scan=(self.tail+data).upper();require(b"<!DOCTYPE" not in scan and b"<!ENTITY" not in scan,"XML entity")
        self.tail=scan[-16:];self.h.update(data);return data
def local(t):return t.rsplit("}",1)[-1]
def child(node,key):
    a=[x for x in node if local(x.tag)==key];require(len(a)==1,"metadata "+key);return a[0]
def val(node,key):return (child(node,key).text or "").strip()
def select(p,receipt,wanted):
    require(p.stat().st_size==receipt["compressedBytes"] and sha(p)==receipt["compressedSHA256"],"compressed identity")
    matched={};count=0
    with p.open("rb") as raw,zstd.ZstdFile(raw,"rb") as stream:
        reader=Reader(stream,receipt["openBytes"]);it=ET.iterparse(reader,events=("start","end"));evt,root=next(it)
        require(evt=="start" and local(root.tag)=="metadata" and int(root.attrib["packages"])==receipt["packageRows"],"root")
        for evt,node in it:
            if evt!="end" or local(node.tag)!="package":continue
            count+=1
            v=child(node,"version").attrib
            ident=(val(node,"name"),v["epoch"],v["ver"],v["rel"],val(node,"arch"))
            if ident in wanted:
                require(ident not in matched,"duplicate primary identity")
                n,e,ver,rel,arch=ident;href=child(node,"location").attrib["href"]
                require(re.fullmatch(r"Packages/[A-Za-z0-9]/[A-Za-z0-9_.+~^%-]+\.rpm",href) and ".." not in href and href.split("/")[-1]==f"{n}-{ver}-{rel}.{arch}.rpm","RPM path")
                c=child(node,"checksum");h=(c.text or "").strip()
                require(c.attrib["type"]=="sha256" and re.fullmatch(r"[0-9a-f]{64}",h),"RPM SHA")
                sizes=child(node,"size").attrib;a,b=int(sizes["package"]),int(sizes["installed"])
                require(0<a<512*2**20 and 0<=b<2*2**30,"RPM size")
                matched[ident]={"rpmHref":href,"rpmSHA256":h,"rpmBytes":a,"installedBytes":b}
            root.remove(node)
        require(count==receipt["packageRows"] and reader.count==receipt["openBytes"] and reader.h.hexdigest()==receipt["openSHA256"],"primary opened identity")
    require(set(matched)==set(wanted),"missing primary identities")
    return matched

def main():
    require(len(sys.argv)==4,"usage: inventory receipt, provenance dir, newly created lock path")
    receipt=Path(sys.argv[1]);metadata=Path(sys.argv[2]);output=Path(sys.argv[3])
    s=checked_json(receipt,SOLVER);p=checked_json(metadata/"small-provenance-receipt.json",PROVENANCE)
    q=checked_json(metadata/"exact-primary-only/primary-streamed-proof-receipt.json",PRIMARY)
    require(s["physicalCleanStockRun"] and s["metadataExit"]==0 and s["solverExit"]==1 and s["inventoryUnchanged"] and s["inventoryRows"]==442 and s["installedRPMs"]==0 and not s["closureAccepted"],"no-install proof")
    def data(name):
        row=s[name];f=Path(row["path"]);require(f.parent==receipt.parent and f.stat().st_size==row["bytes"] and sha(f)==row["sha256"],name+" identity");return f.read_bytes()
    inventory=parse_inventory(data("inventory"));rows=parse_plan(data("solverOutput"),inventory)
    for repo,b in BASES.items():
        rr=p["repos"][repo];m=rr["metadataRows"]["primary"];v=q["repos"][repo]
        require(rr["repomdURL"]==b+"repodata/repomd.xml" and m["url"].startswith(b+"repodata/") and sha(metadata/(repo+"-repomd.xml"))==rr["primaryHashes"]["sha256"],"repo")
        require((m["bytes"],m["checksum"],m["openBytes"],m["openChecksum"]["sha256"])==(v["compressedBytes"],v["compressedSHA256"],v["openBytes"],v["openSHA256"]),"primary receipt")
        path=Path(v["primaryPath"]);require(path.parent==metadata/"exact-primary-only","primary file")
        keys={k for k,x in rows.items() if x["repo"]==repo}
        for k,record in select(path,v,keys).items():rows[k].update(record,rpmURL=b+record["rpmHref"])
    packages=[{"identity":list(k),**v} for k,v in sorted(rows.items())]
    require(len({x["rpmSHA256"] for x in packages})==185 and len({x["rpmHref"] for x in packages})==185,"duplicate RPM artifact")
    total=sum(x["rpmBytes"] for x in packages);installed=sum(x["installedBytes"] for x in packages)
    require(271.5*2**20<=total<272.5*2**20 and 865.5*2**20<=installed<866.5*2**20,"physical transaction size mismatch")
    lock={"schema":1,"inventoryReceiptSHA256":SOLVER,"metadataReceiptSHA256":PROVENANCE,"primaryReceiptSHA256":PRIMARY,
          "inboundCount":185,"newCount":180,"upgradeCount":5,"replacementCount":5,
          "totalRPMBytes":total,"totalInstalledBytesBeforeReplacedSubtotal":installed,"packages":packages,
          "RPMDownloadCount":0,"RPMIndividualSignaturesVerified":False,"closureInstallAuthorized":False,"closureAccepted":False}
    with output.open("x") as f:json.dump(lock,f,indent=2,sort_keys=True);f.write("\n");f.flush();os.fsync(f.fileno())
    print(json.dumps({k:v for k,v in lock.items() if k!="packages"},sort_keys=True),sha(output))
if __name__=="__main__":main()
