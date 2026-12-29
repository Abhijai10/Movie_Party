"""Pure owned developer evidence validation; no browser or network.
Public Chromium sandbox diagnostics plus independent local renderer process
and owned PNG/DOM are complementary, not arbitrary provider acceptance.
"""
import hashlib
from html.parser import HTMLParser
import re
import struct
import zlib

WIDTH, HEIGHT = 1024, 640
MAX_DOM = 256 * 1024
MAX_PNG = 2 * 1024 * 1024
MARKER = "MPW4-OWNED-RESOURCE-V1"
REQUIRED_ROWS = {
    "Layer 1 Sandbox": "Namespace",
    "PID namespaces": "Yes",
    "Network namespaces": "Yes",
    "Seccomp-BPF sandbox": "Yes",
    "Seccomp-BPF sandbox supports TSYNC": "Yes",
}


class SandboxTable(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.table_count=0;self.evaluation_count=0
        self.in_table=False;self.in_row=False;self.in_cell=False
        self.in_evaluation=False;self.evaluation=[];self.rows=[];self.cells=[]
    def handle_starttag(self, tag, attrs):
        d=dict(attrs)
        if d.get("id")=="sandbox-status":
            if tag not in ("table","tbody") or self.in_table:
                raise ValueError("table")
            self.table_count+=1;self.in_table=True;self.table_tag=tag
        if d.get("id")=="evaluation":
            if self.in_evaluation:raise ValueError("evaluation")
            self.evaluation_count+=1;self.in_evaluation=True;self.eval_tag=tag
        if self.in_table and tag=="tr":
            if self.in_row:raise ValueError("nested-row")
            self.in_row=True;self.cells=[]
        if self.in_table and tag=="td":
            if not self.in_row or self.in_cell:raise ValueError("cell")
            self.in_cell=True;self.cell=[]
    def handle_data(self, data):
        if self.in_cell:self.cell.append(data)
        if self.in_evaluation:self.evaluation.append(data)
    def handle_endtag(self, tag):
        if self.in_cell and tag=="td":
            self.cells.append(" ".join("".join(self.cell).split()));self.in_cell=False
        if self.in_row and tag=="tr":
            if self.in_cell or len(self.cells)!=2:raise ValueError("row")
            self.rows.append(tuple(self.cells));self.in_row=False
        if self.in_table and tag==self.table_tag:
            if self.in_row:raise ValueError("table-end")
            self.in_table=False
        if self.in_evaluation and tag==self.eval_tag:self.in_evaluation=False


def sandbox_dom(raw):
    if len(raw)>MAX_DOM:raise ValueError("dom-size")
    p=SandboxTable();p.feed(raw.decode("utf-8"));p.close()
    if p.table_count!=1 or p.evaluation_count!=1 or p.in_table or p.in_evaluation:
        raise ValueError("diagnostics")
    rows=dict(p.rows)
    if len(rows)!=len(p.rows):raise ValueError("duplicate-row")
    if any(rows.get(key)!=value for key,value in REQUIRED_ROWS.items()):
        raise ValueError("stock-sandbox-layer")
    if " ".join("".join(p.evaluation).split())!="You are adequately sandboxed.":
        raise ValueError("overall-sandbox")
    return {"stockNamespace":True,"pidNamespace":True,"networkNamespace":True,
            "seccompBPF":True,"seccompTSYNC":True,"overall":True}


def renderer_process_status(raw, fixture_uid):
    """Only /proc status of invocation-owned verified renderer PID, never
    another user's or unrelated process. Caller owns PID/exe validation."""
    if not 0<fixture_uid<2**31 or len(raw)>32*1024:raise ValueError("proc-input")
    fields={}
    for line in raw.decode("ascii").splitlines():
        if ":" not in line:continue
        k,v=line.split(":",1)
        if k in fields:raise ValueError("proc-duplicate")
        fields[k]=v.strip()
    if (fields.get("Uid","").split()!=[str(fixture_uid)]*4
            or fields.get("NoNewPrivs")!="1" or fields.get("Seccomp")!="2"
            or not re.fullmatch(r"0{16}",fields.get("CapEff",""))
            or len(fields.get("NSpid","").split())<2
            or not all(v.isdecimal() and int(v)>0 for v in fields["NSpid"].split())):
        raise ValueError("renderer-kernel-sandbox")
    return {"sameNonrootUID":True,"noNewPrivs":True,"seccompFilter":True,
            "effectiveCapabilitiesZero":True,"nestedPIDNamespace":True}


class OwnedMain(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.count=0;self.in_main=False;self.text=[]
    def handle_starttag(self,tag,attrs):
        if tag=="main" and dict(attrs).get("id")=="owned":
            if self.in_main:raise ValueError("nested-main")
            self.count+=1;self.in_main=True
    def handle_data(self,data):
        if self.in_main:self.text.append(data)
    def handle_endtag(self,tag):
        if tag=="main" and self.in_main:self.in_main=False


def owned_dom(raw):
    if len(raw)>MAX_DOM:raise ValueError("dom-size")
    p=OwnedMain();p.feed(raw.decode("utf-8"));p.close()
    if p.count!=1 or p.in_main or "".join(p.text).strip()!=MARKER:
        raise ValueError("owned-dom")
    return {"ownedMarker":MARKER,"sha256":hashlib.sha256(raw).hexdigest()}


def paeth(a,b,c):
    p=a+b-c;pa,pb,pc=abs(p-a),abs(p-b),abs(p-c)
    return a if pa<=pb and pa<=pc else b if pb<=pc else c


def owned_png(raw):
    """Strict bounded common PNG output, verified CRC, logical dimensions
    and sampled owned-card pixel colors. No screenshot leaves the guest."""
    if len(raw)>MAX_PNG or not raw.startswith(b"\x89PNG\r\n\x1a\n"):
        raise ValueError("png-header")
    i=8; chunks=[];head=None;end=False;seen_idat=False;idat_closed=False
    while i<len(raw):
        if i+12>len(raw):raise ValueError("png-chunk")
        n=struct.unpack_from(">I",raw,i)[0];kind=raw[i+4:i+8];i+=8
        if not re.fullmatch(rb"[A-Za-z]{4}",kind) or kind[2]&32:raise ValueError("png-chunk-type")
        if n>MAX_PNG or i+n+4>len(raw):raise ValueError("png-length")
        data=raw[i:i+n];crc=struct.unpack_from(">I",raw,i+n)[0];i+=n+4
        if zlib.crc32(kind+data)!=crc:raise ValueError("png-crc")
        if head is None and kind!=b"IHDR":raise ValueError("png-order")
        if kind==b"IHDR":
            if head is not None or n!=13:raise ValueError("png-ihdr")
            head=struct.unpack(">IIBBBBB",data)
        elif kind==b"IDAT":
            if idat_closed:raise ValueError("png-idat")
            seen_idat=True;chunks.append(data)
        elif kind==b"IEND":
            if n or not seen_idat or i!=len(raw):raise ValueError("png-end")
            end=True;break
        elif not kind[0]&32:
            raise ValueError("png-critical")
        elif seen_idat:
            idat_closed=True
    if not head or not end:raise ValueError("png-incomplete")
    width,height,depth,ctype,compression,filters,interlace=head
    if (width,height)!=(WIDTH,HEIGHT) or depth!=8 or ctype not in (2,6) or compression or filters or interlace:
        raise ValueError("png-layout")
    channels=3 if ctype==2 else 4
    rowbytes=width*channels;limit=(rowbytes+1)*height
    decoder=zlib.decompressobj()
    data=decoder.decompress(b"".join(chunks),limit+1)
    if len(data)!=limit or not decoder.eof or decoder.unused_data or decoder.unconsumed_tail:
        raise ValueError("png-deflate")
    prev=bytearray(rowbytes); counts=[0,0,0];corners={}
    for y in range(height):
        off=y*(rowbytes+1);kind=data[off];row=bytearray(data[off+1:off+1+rowbytes])
        if kind>4:raise ValueError("png-filter")
        for x,v in enumerate(row):
            left=row[x-channels] if x>=channels else 0
            up=prev[x];ul=prev[x-channels] if x>=channels else 0
            pred=0 if kind==0 else left if kind==1 else up if kind==2 else (left+up)//2 if kind==3 else paeth(left,up,ul)
            row[x]=(v+pred)&255
        for x in range(width):
            rgb=tuple(row[x*channels:x*channels+3])
            if channels==4 and row[x*channels+3]!=255:raise ValueError("png-alpha")
            near=lambda expected:all(abs(a-b)<=2 for a,b in zip(rgb,expected))
            if near((22,32,57)):counts[0]+=1
            if near((69,46,115)):counts[1]+=1
            if min(rgb)>=250:counts[2]+=1
            if x in (0,width-1) and y in (0,height-1):corners[(x,y)]=near((22,32,57))
        prev=row
    if not all(corners.values()) or counts[0]<width*height//4 or counts[1]<width*height//100 or counts[2]<8:
        raise ValueError("owned-pixel-colors")
    return {"width":width,"height":height,"sha256":hashlib.sha256(raw).hexdigest(),
            "ownedBackgroundPixels":counts[0],"ownedCardPixels":counts[1],"nearWhiteTextPixels":counts[2]}
