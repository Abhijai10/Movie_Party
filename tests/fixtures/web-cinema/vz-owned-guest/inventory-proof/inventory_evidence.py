"""Pure host interpretation of exact owned RPM inventory/solver serial frames."""
import base64,hashlib,re
from guest_inventory_solver import inventory_bytes,MAX_INVENTORY,MAX_OUTPUT,sha

CAP=1048576

def frame(lines,label,cap):
    begin=rf"MPW4_{label}_BEGIN bytes=(\d+) sha256=([0-9a-f]{{64}}) chunks=(\d+)"
    found=[(i,m) for i,line in enumerate(lines) if (m:=re.fullmatch(begin,line))]
    if len(found)!=1:raise ValueError("frame-begin")
    i,m=found[0];size,want,n=int(m[1]),m[2],int(m[3])
    if not 0<=size<=cap or not 0<=n<=1024:raise ValueError("frame-size")
    if i+n+1>=len(lines) or lines[i+n+1]!=f"MPW4_{label}_END":
        raise ValueError("frame-end")
    if lines.count(f"MPW4_{label}_END")!=1:raise ValueError("frame-duplicate-end")
    chunks=[]
    for idx in range(n):
        prefix=f"MPW4_{label}_PART {idx} "
        x=lines[i+1+idx]
        if not x.startswith(prefix):raise ValueError("frame-order")
        value=x[len(prefix):]
        if not re.fullmatch(r"[A-Za-z0-9+/=]{1,768}",value):raise ValueError("frame-base64")
        chunks.append(value)
    if sum(line.startswith(f"MPW4_{label}_PART ") for line in lines)!=n:
        raise ValueError("frame-duplicate-part")
    data=base64.b64decode("".join(chunks),validate=True)
    if len(data)!=size or sha(data)!=want:raise ValueError("frame-hash")
    return data,i,i+n+1

def exit_marker(lines,label):
    found=[int(m[1]) for line in lines if (m:=re.fullmatch(rf"MPW4_{label}_EXIT=(-?\d+)",line))]
    if len(found)!=1:raise ValueError("exit-marker")
    return found[0]

def parse_evidence(serial,clean_stop):
    if len(serial)>CAP:raise ValueError("serial-cap")
    lines=serial.decode("utf-8",errors="replace").splitlines()
    if any(x.startswith("MPW4_INVENTORY_SOLVER_REFUSED") or x=="MPW4_METADATA_UNMOUNT_REFUSED" for x in lines):
        raise ValueError("guest-explicit-refusal")
    inventory,ia,ib=frame(lines,"RPM_INVENTORY",MAX_INVENTORY)
    if inventory_bytes(inventory)!=inventory:raise ValueError("inventory-canonical")
    metadata,ma,mb=frame(lines,"DNF_METADATA",MAX_OUTPUT)
    if not ib<ma:raise ValueError("evidence-order")
    metadata_exit=exit_marker(lines,"DNF_METADATA")
    solve_exit=exit_marker(lines,"DNF_SOLVE")
    solve=None
    if metadata_exit==0:
        solve,sa,sb=frame(lines,"DNF_SOLVE",MAX_OUTPUT)
        if not mb<sa or solve_exit<0:raise ValueError("solver-order")
    elif solve_exit!=-1 or any(x.startswith("MPW4_DNF_SOLVE_BEGIN") for x in lines):
        raise ValueError("solver-ran-after-metadata-refusal")
    unchanged="MPW4_RPM_INVENTORY_UNCHANGED sha256="+sha(inventory)
    marker="MPW4_INVENTORY_SOLVER_EVIDENCE_CAPTURED_NO_INSTALL"
    if lines.count(unchanged)!=1 or lines.count(marker)!=1 or lines.index(unchanged)>=lines.index(marker):
        raise ValueError("inventory-changed-or-missing")
    last=sb if solve is not None else mb
    if not last<lines.index(unchanged) or not clean_stop:raise ValueError("no-clean-evidence")
    return {"inventory":inventory,"inventorySHA256":sha(inventory),"inventoryRows":len(inventory.splitlines()),
            "metadataOutput":metadata,"metadataExit":metadata_exit,"solverOutput":solve,"solverExit":solve_exit,
            "inventoryUnchanged":True,"cleanStop":True,
            "solverCandidateCaptured":metadata_exit==0 and solve is not None,
            "closureAccepted":False,"installedRPMs":0}
