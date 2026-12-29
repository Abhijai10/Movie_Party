import struct, unittest, zlib
import owned_render_evidence as e


def sandbox(rows=None,evaluation="You are adequately sandboxed."):
    rows=rows if rows is not None else list(e.REQUIRED_ROWS.items())
    return ("<table id='sandbox-status'>"+"".join(f"<tr><td>{k}</td><td>{v}</td></tr>" for k,v in rows)
            +f"</table><p id='evaluation'>{evaluation}</p>").encode()


def proc(**fields):
    base={"Uid":"1000 1000 1000 1000","NoNewPrivs":"1","Seccomp":"2","CapEff":"0000000000000000","NSpid":"99 3"}
    return "\n".join(f"{k}: {v}" for k,v in {**base,**fields}.items()).encode()


def chunk(k,b):
    return struct.pack(">I",len(b))+k+b+struct.pack(">I",zlib.crc32(k+b))


def png(*,blank=False,bad_size=False):
    w,h=e.WIDTH,e.HEIGHT
    lines=[]
    for y in range(h):
        line=bytearray([0])
        for x in range(w):
            if blank:p=(255,255,255)
            elif 200<=x<440 and 140<=y<220:
                p=(255,255,255) if 300<=x<340 and 175<=y<185 else (69,46,115)
            else:p=(22,32,57)
            line.extend(p)
        lines.append(line)
    head=struct.pack(">IIBBBBB",w+int(bad_size),h,8,2,0,0,0)
    return b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",head)+chunk(b"IDAT",zlib.compress(b"".join(lines)))+chunk(b"IEND",b"")


class Evidence(unittest.TestCase):
    def test_stock_namespace_and_seccomp(self):
        self.assertTrue(e.sandbox_dom(sandbox())["overall"])
        for key in e.REQUIRED_ROWS:
            bad=[(k,"No" if k==key else v) for k,v in e.REQUIRED_ROWS.items()]
            with self.subTest(key=key),self.assertRaises(ValueError):e.sandbox_dom(sandbox(bad))
        with self.assertRaises(ValueError):e.sandbox_dom(sandbox(evaluation="You are NOT adequately sandboxed."))
        with self.assertRaises(ValueError):e.sandbox_dom(sandbox(list(e.REQUIRED_ROWS.items())+[("PID namespaces","Yes")]))
    def test_independent_renderer_kernel(self):
        self.assertTrue(e.renderer_process_status(proc(),1000)["seccompFilter"])
        for kwargs in ({"Uid":"0 0 0 0"},{"Seccomp":"0"},{"NoNewPrivs":"0"},{"CapEff":"0000000000000001"},{"NSpid":"9"}):
            with self.subTest(kwargs=kwargs),self.assertRaises(ValueError):e.renderer_process_status(proc(**kwargs),1000)
    def test_exact_owned_dom_not_similar(self):
        self.assertEqual(e.owned_dom(b'<html><main id="owned">MPW4-OWNED-RESOURCE-V1</main></html>')["ownedMarker"],e.MARKER)
        for bad in (b'<main id="owned">MPW4-OWNED-RESOURCE-V2</main>',b'<p>MPW4-OWNED-RESOURCE-V1</p>',
                    b'<main id="owned">MPW4-OWNED-RESOURCE-V1</main><main id="owned">MPW4-OWNED-RESOURCE-V1</main>'):
            with self.assertRaises(ValueError):e.owned_dom(bad)
    def test_owned_png_pixels_and_blank_refusal(self):
        good=png();self.assertGreater(e.owned_png(good)["ownedCardPixels"],1000)
        for bad in (png(blank=True),png(bad_size=True),good[:-1],good+b"x",
                    good[:40]+bytes([good[40]^1])+good[41:]):
            with self.assertRaises(ValueError):e.owned_png(bad)
if __name__=="__main__":unittest.main(verbosity=2)
