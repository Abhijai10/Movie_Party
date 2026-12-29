"""Disabled unbundled no-NIC developer guest fixed resource client.
Only exact approved profile may use the one existing host vsock port. No remote
URLs, DNS, HTTP proxy, real provider, credentials or arbitrary filesystem input.
"""
import base64, hashlib, json, os, pathlib, platform, socket, struct, time, uuid, zlib

APPROVED_GUEST_ORIGIN_PROFILE = None
HOST_CID, PORT = 2, 45941
ROOT = pathlib.Path('/var/tmp/mpw4-owned-render')
DOCUMENT = b'''<!doctype html><meta charset="utf-8"><title>MPW4 owned finite fixture</title>
<style>body{margin:0;display:grid;place-items:center;height:100vh;background:#162039;color:white;font:24px sans-serif}main{padding:32px;background:#452e73;border-radius:12px}img{display:block;margin:10px auto 0;image-rendering:pixelated}</style>
<main id="owned">MPW4-OWNED-RESOURCE-V1<img id="owned-asset" src="owned.png" width="32" height="32" alt=""></main>'''
ASSET = base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAJElEQVR42mOQOLkOjjjzUuEIlzjDINRAjCJk8cGoYTQeBoUGAJHHNZA4vqGnAAAAAElFTkSuQmCC',validate=True)
RESOURCES={'owned-document-v1':(DOCUMENT,4096),'owned-asset-v1':(ASSET,16384)}
FOREIGN = 'ffffffff-ffff-4fff-ffff-ffffffffffff'

def require(check,label):
    if not check:raise ValueError(label)

def sha(raw):return hashlib.sha256(raw).hexdigest()

def asset_valid(raw):
    require(raw[:8]==b'\x89PNG\r\n\x1a\n' and len(raw)==93,'owned-asset-layout')
    pos=8;chunks=[];data=[]
    while pos<len(raw):
        require(pos+12<=len(raw),'owned-asset-frame')
        n=struct.unpack_from('>I',raw,pos)[0];kind=raw[pos+4:pos+8];pos+=8
        require(n<=128 and pos+n+4<=len(raw),'owned-asset-chunk-size')
        b=raw[pos:pos+n];crc=struct.unpack_from('>I',raw,pos+n)[0];pos+=n+4
        require(zlib.crc32(kind+b)==crc,'owned-asset-crc');chunks.append(kind);data.append(b)
    require(chunks==[b'IHDR',b'IDAT',b'IEND'] and struct.unpack('>IIBBBBB',data[0])==(16,16,8,2,0,0,0) and not data[-1],'owned-asset-ihdr')
    d=zlib.decompressobj();plain=d.decompress(data[1],785)
    expected=b''.join(b'\0'+b''.join(bytes((24,201,174) if (x//4+y//4)%2==0 else (9,110,101)) for x in range(16)) for y in range(16))
    require(d.eof and not d.unused_data and not d.unconsumed_tail and plain==expected,'owned-asset-pixels')
    return {'width':16,'height':16,'sha256':sha(raw)}

def profile_valid(value):
    require(isinstance(value,dict) and set(value)=={'main','revoked','expired'},'origin-profile')
    names=[value[k] for k in ('main','revoked','expired')]
    require(all(isinstance(x,str) and str(uuid.UUID(x))==x and x not in (FOREIGN,'00000000-0000-0000-0000-000000000000') for x in names) and len(set(names))==3,'origin-profile-lease')
    return value

def frame(lease,generation,resource):
    require(str(uuid.UUID(lease))==lease and generation in (1,2,3) and resource in RESOURCES,'origin-frame')
    return f'MPW4/3 {lease} {generation} {resource}\n'.encode('ascii')

def response(raw,lease,generation,resource):
    expected,cap=RESOURCES[resource]
    prefix=f'MPW4/3 200 {lease} {generation} {resource} {len(expected)}\n'.encode('ascii')
    require(len(raw)<=cap+128 and raw.startswith(prefix) and len(raw)==len(prefix)+len(expected),'origin-response-frame')
    received=raw[len(prefix):];require(sha(received)==sha(expected) and received==expected,'origin-response-body')
    return received

def guest_only():
    require(platform.system()=='Linux' and platform.machine()=='aarch64' and os.getuid()>0 and os.getuid()==os.geteuid() and hasattr(socket,'AF_VSOCK'),'guest-identity')
    require({p.name for p in pathlib.Path('/sys/class/net').iterdir()}=={'lo'},'guest-nic')
    require(all(line.split()[0]=='lo' for line in pathlib.Path('/proc/net/route').read_text().splitlines()[1:]),'IPv4-route')
    require(all(line.split()[-1]=='lo' for line in pathlib.Path('/proc/net/ipv6_route').read_text().splitlines()),'IPv6-route')

def exchange(wire,cap,fragment=False):
    # No fallback destination. On a refused request require actual empty EOF,
    # not a connection error, timeout or arbitrary status interpreted as success.
    require(len(wire)<=96 and 0<cap<=16512,'origin-wire-cap')
    deadline=time.monotonic()+2
    with socket.socket(socket.AF_VSOCK,socket.SOCK_STREAM) as s:
        def budget():
            remain=deadline-time.monotonic();require(remain>0,'origin-deadline');s.settimeout(remain)
        budget();s.connect((HOST_CID,PORT));budget()
        if fragment:s.sendall(wire[:7]);budget();s.sendall(wire[7:])
        else:s.sendall(wire)
        s.shutdown(socket.SHUT_WR);r=bytearray()
        while True:
            budget();b=s.recv(min(4096,cap-len(r)+1))
            if not b:break
            r+=b;require(len(r)<=cap,'origin-response-cap')
        return bytes(r)

def receive_owned_origin():
    profile=profile_valid(APPROVED_GUEST_ORIGIN_PROFILE);guest_only()
    doc='owned-document-v1';asset='owned-asset-v1';main=profile['main']
    neg=[b'MPW4/3 https://invalid.example\n',frame(main,1,doc)+b'X',frame(FOREIGN,1,doc),
         frame(profile['revoked'],2,doc),frame(profile['expired'],3,doc)]
    require(all(exchange(x,128)==b'' for x in neg),'origin-negative-nonempty')
    document=response(exchange(frame(main,1,doc),4096+128,True),main,1,doc)
    image=response(exchange(frame(main,1,asset),16384+128),main,1,asset)
    require(exchange(frame(main,1,doc),128)==b'','origin-replay-nonempty')
    guest_only();asset_evidence=asset_valid(image)
    return document,image,{'documentSHA256':sha(document),'assetSHA256':sha(image),'asset':asset_evidence,'emptyEOFDenials':6,'exactAccepted':2,'providerRuns':0}

def write_owned_scene(root):
    require(root==ROOT and root.is_dir() and not root.is_symlink() and root.stat().st_uid==os.getuid(),'origin-owned-root')
    doc,asset,evidence=receive_owned_origin()
    for name,raw in (('owned.html',doc),('owned.png',asset)):
        p=root/name
        with p.open('xb') as out:out.write(raw);out.flush();os.fsync(out.fileno())
        p.chmod(0o400)
    return evidence
