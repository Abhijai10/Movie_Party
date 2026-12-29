"""Pure exact source derivatives for the separately reviewed owned-origin renderer.
Historical pinned renderer/validator files remain byte-identical; no fuzzy patch,
execution, profile enablement, VM, package, provider, or filesystem writes.
"""
import hashlib
from pathlib import Path

METADATA = {'guest_owned_renderer.py': {'baseSHA256': '6769e549e0463c0ed323b8479de5fda14e983460902571fda6d83ee052b593e1', 'derivedSHA256': 'e5a150d86d3b7be28b2cbd6d70ae3fde73df670802850b4bff74d18cef482748'}, 'owned_render_evidence.py': {'baseSHA256': 'a1401424238841733a76a0f1fc8c0e526bcd240b9c9343e62bcc34f9652b94d7', 'derivedSHA256': 'c9b8ec7cd883fa7d174a90a4b6a09cd4785681941033863d17d564e35cd8aab8'}}

REPLACEMENTS = {
    'guest_owned_renderer.py': [
        ('APPROVED_OWNED_RENDER = False\nROOT=Path("/var/tmp/mpw4-owned-render")\n',
         'APPROVED_OWNED_RENDER = False\nAPPROVED_OWNED_ORIGIN_SCENE = False\nROOT=Path("/var/tmp/mpw4-owned-render")\n'),
        ('        (ROOT/name).mkdir(mode=0o700)\n    html=ROOT/"owned.html";html.write_bytes(CARD);html.chmod(0o400)\n    # Create inherited fixed FD3/FD4 protocol channel only, no TCP port.\n',
         '        (ROOT/name).mkdir(mode=0o700)\n    html=ROOT/"owned.html";origin_evidence=None\n    if APPROVED_OWNED_ORIGIN_SCENE:\n        # Exact separate developer source only: bytes are actually admitted\n        # and returned from host vsock, then saved in this owned profile.\n        from guest_owned_origin import write_owned_scene\n        origin_evidence=write_owned_scene(ROOT)\n    else:\n        html.write_bytes(CARD);html.chmod(0o400)\n    # Create inherited fixed FD3/FD4 protocol channel only, no TCP port.\n'),
        ('            dom,dom_raw=wait_dom(cdp,session,owned_dom,html.as_uri(),"chrome://sandbox/")\n            processes=renderers(cdp,p.pid,os.getuid())\n',
         '            dom,dom_raw=wait_dom(cdp,session,owned_dom,html.as_uri(),"chrome://sandbox/")\n            if origin_evidence is not None:\n                exp="(()=>{const i=document.getElementById(\'owned-asset\');return i?{complete:i.complete,width:i.naturalWidth,height:i.naturalHeight,src:i.src}:null})()"\n                result=cdp.call("Runtime.evaluate",{"expression":exp,"returnByValue":True},session,timeout=5)\n                decoded=result.get("result",{}).get("value")\n                require(decoded=={"complete":True,"width":16,"height":16,"src":(ROOT/"owned.png").as_uri()},"owned-origin-browser-asset-decode")\n                origin_evidence["browserDecoded"]=decoded\n            processes=renderers(cdp,p.pid,os.getuid())\n'),
        ('            png=owned_png(data)\n            (ROOT/"owned-render.png").write_bytes(data)\n',
         '            png=owned_png(data)\n            if origin_evidence is not None:\n                actual_image=owned_png(data,require_asset=True)\n                origin_evidence["assetPixelCounts"]={k:actual_image[k] for k in ("ownedAssetBrightPixels","ownedAssetDarkPixels")}\n                with (ROOT/"owned-origin-evidence.json").open("x") as f:\n                    json.dump(origin_evidence,f,sort_keys=True);f.write("\\n");f.flush();os.fsync(f.fileno())\n            (ROOT/"owned-render.png").write_bytes(data)\n'),
    ],
    'owned_render_evidence.py': [
        ('\ndef owned_png(raw):\n    """Strict bounded common PNG output, verified CRC, logical dimensions\n',
         '\ndef owned_png(raw, *, require_asset=False):\n    """Strict bounded common PNG output, verified CRC, logical dimensions\n'),
        ('        raise ValueError("png-deflate")\n    prev=bytearray(rowbytes); counts=[0,0,0];corners={}\n    for y in range(height):\n',
         '        raise ValueError("png-deflate")\n    prev=bytearray(rowbytes); counts=[0,0,0];corners={};asset_counts=[0,0]\n    for y in range(height):\n'),
        ('            if min(rgb)>=250:counts[2]+=1\n            if x in (0,width-1) and y in (0,height-1):corners[(x,y)]=near((22,32,57))\n',
         '            if min(rgb)>=250:counts[2]+=1\n            if require_asset:\n                if near((24,201,174)):asset_counts[0]+=1\n                if near((9,110,101)):asset_counts[1]+=1\n            if x in (0,width-1) and y in (0,height-1):corners[(x,y)]=near((22,32,57))\n'),
        ('        raise ValueError("owned-pixel-colors")\n    return {"width":width,"height":height,"sha256":hashlib.sha256(raw).hexdigest(),\n            "ownedBackgroundPixels":counts[0],"ownedCardPixels":counts[1],"nearWhiteTextPixels":counts[2]}\n',
         '        raise ValueError("owned-pixel-colors")\n    result={"width":width,"height":height,"sha256":hashlib.sha256(raw).hexdigest(),\n            "ownedBackgroundPixels":counts[0],"ownedCardPixels":counts[1],"nearWhiteTextPixels":counts[2]}\n'),
        ('            "ownedBackgroundPixels":counts[0],"ownedCardPixels":counts[1],"nearWhiteTextPixels":counts[2]}\n',
         '            "ownedBackgroundPixels":counts[0],"ownedCardPixels":counts[1],"nearWhiteTextPixels":counts[2]}\n    if require_asset:\n        if min(asset_counts)<100:raise ValueError("owned-origin-asset-pixel-colors")\n        result.update({"ownedAssetBrightPixels":asset_counts[0],"ownedAssetDarkPixels":asset_counts[1]})\n    return result\n'),
    ],
}

def sha(raw):return hashlib.sha256(raw).hexdigest()

def derive(name,raw):
    if name not in METADATA or sha(raw)!=METADATA[name]['baseSHA256']:
        raise ValueError('exact-historical-source')
    text=raw.decode('utf-8')
    for old,new in REPLACEMENTS[name]:
        if text.count(old)!=1:raise ValueError('exact-derivative-anchor')
        text=text.replace(old,new)
    result=text.encode('utf-8')
    if sha(result)!=METADATA[name]['derivedSHA256']:
        raise ValueError('exact-derivative-hash')
    return result

def source_derivatives():
    root=Path(__file__).resolve().parent.parent/'renderer-proof'
    return {name:derive(name,(root/name).read_bytes()) for name in METADATA}
