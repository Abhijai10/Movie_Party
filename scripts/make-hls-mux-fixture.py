"""Repackage (never synthesize) the existing repo's AAC test samples for the clear HLS fixture.
Run from the repo root with one new, empty output directory. All formats/IDs are fixture-specific.
"""
from pathlib import Path
import struct
import sys

B = lambda n: struct.pack(">I", n)
U = lambda data, p: struct.unpack_from(">I", data, p)[0]
def box(kind, payload):
    return B(8+len(payload)) + kind + payload

def boxes(data):
    p = 0
    while p < len(data):
        n, k = struct.unpack_from(">I4s", data, p)
        h = 8
        if n == 1:
            n = struct.unpack_from(">Q", data, p + 8)[0]
            h = 16
        assert h <= n <= len(data) - p
        yield k, data[p+h:p+n]
        p += n

def one(data, key):
    return next(v for k,v in boxes(data) if k == key)

def replace(data, key, value):
    return b"".join(box(k, value if k == key else v) for k,v in boxes(data))

def copied_audio(root):
    original = (root / "movie_party_test_with_audio_320x240.mp4").read_bytes()
    trak = next(v for k,v in boxes(one(original, b"moov")) if k == b"trak" and one(one(v,b"mdia"),b"hdlr")[8:12] == b"soun")
    mdia = one(trak,b"mdia"); minf = one(mdia,b"minf"); stbl = one(minf,b"stbl")
    assert U(one(mdia,b"mdhd"),12)==44100 and U(one(trak,b"tkhd"),12)==2
    sizes = [n for (n,) in struct.iter_unpack(">I",one(stbl,b"stsz")[12:])]
    chunks = [n for (n,) in struct.iter_unpack(">I",one(stbl,b"stco")[8:])]
    entries = list(struct.iter_unpack(">III",one(stbl,b"stsc")[8:]))
    samples=[]
    for i,pos in enumerate(chunks,1):
        _,count,desc=next(t for t in reversed(entries) if t[0]<=i)
        assert desc==1
        for _ in range(count):
            size=sizes[len(samples)]
            samples.append(original[pos:pos+size]); pos+=size
    assert len(samples)==len(sizes)>=129
    assert U(one(stbl,b"stts"),12)==1024
    empty=b"".join(box(k,bytes(12 if k==b"stsz" else 8)) for k in [b"stts",b"stsc",b"stsz",b"stco"])
    minf=replace(minf,b"stbl",box(b"stsd",one(stbl,b"stsd"))+empty)
    mdia=replace(mdia,b"minf",minf)
    mdhd=bytearray(one(mdia,b"mdhd"));mdhd[16:20]=bytes(4)
    mdia=replace(mdia,b"mdhd",mdhd)
    tkhd=bytearray(one(trak,b"tkhd"));tkhd[20:24]=bytes(4)
    return box(b"trak",box(b"tkhd",tkhd)+box(b"mdia",mdia)),samples

def main(out):
    out.mkdir(exist_ok=True)
    assert not list(out.iterdir()),"use an empty fixture directory"
    root=Path("src-tauri/tests/fixtures"); source=root/"hls-clear"
    tr,samples=copied_audio(root)
    init=(source/"init.mp4").read_bytes(); moov=one(init,b"moov")
    trex=box(b"trex",bytes(4)+B(2)+B(1)+B(1024)+B(0)+B(0))
    moov=replace(moov,b"mvex",one(moov,b"mvex")+trex)+tr
    mvhd=bytearray(one(moov,b"mvhd")); mvhd[-4:]=B(3)
    (out/"init.mp4").write_bytes(replace(init,b"moov",replace(moov,b"mvhd",mvhd)))
    for j in range(3):
        seg=(source/f"part-{j}.m4s").read_bytes()
        moof=one(seg,b"moof"); video_payload=one(seg,b"mdat"); vt=one(moof,b"traf")
        seq=samples[j*43:(j+1)*43]
        def audio_traf(offset):
            return box(b"traf",box(b"tfhd",B(0x020008)+B(2)+B(1024))+box(b"tfdt",B(0)+B(j*43*1024))+box(b"trun",B(0x201)+B(len(seq))+B(offset)+b"".join(B(len(x)) for x in seq)))
        new_start=len(moof)+len(audio_traf(0))+16
        run=bytearray(one(vt,b"trun")); run[8:12]=B(new_start)
        moof=replace(moof,b"traf",replace(vt,b"trun",run))+audio_traf(new_start+len(video_payload))
        (out/f"part-{j}.m4s").write_bytes(box(b"moof",moof)+box(b"mdat",video_payload+b"".join(seq)))
    playlist=(source/"clip.m3u8").read_text().split("part-2.m4s")[0]+"part-2.m4s\n#EXT-X-ENDLIST\n"
    (out/"clip.m3u8").write_text(playlist)

if __name__=="__main__":
    main(Path(sys.argv[1]))
