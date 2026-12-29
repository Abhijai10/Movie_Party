"""Exact owned process privilege evidence, no mutation.
No capability acquisition, credential change, or environment modification.
"""
import pathlib,re
def require(ok,label):
    if not ok:raise ValueError(label)
def zero_status(data,uid,gid):
    require(type(uid)==int and uid>0 and type(gid)==int and gid>0,"positive-expected-owner")
    require(0<len(data)<=16384,"owned-status-cap")
    fields={}
    for row in data.decode("ascii").splitlines():
        if ":" not in row:continue
        k,v=row.split(":",1)
        require(k not in fields,"duplicate-status-field")
        fields[k]=v.strip()
    names=("Uid","Gid","CapInh","CapPrm","CapEff","CapAmb")
    require(all(k in fields for k in names),"missing-privilege-field")
    u=fields["Uid"].split();g=fields["Gid"].split()
    require(u==[str(uid)]*4 and g==[str(gid)]*4,"exact-nonroot-UID-GID")
    caps={k:fields[k] for k in names[2:]}
    require(all(v=="0000000000000000" for v in caps.values()),"nonzero-effective-permitted-ambient-inheritable")
    return {"uid":[uid]*4,"gid":[gid]*4,"capabilitySets":caps}
def read_zero_status(proc_status,uid,gid):
    with pathlib.Path(proc_status).open("rb") as f:data=f.read(16385)
    return zero_status(data,uid,gid)
