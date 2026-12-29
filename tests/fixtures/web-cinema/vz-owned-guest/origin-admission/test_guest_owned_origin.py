import ast, hashlib, struct, types, unittest, zlib
from unittest.mock import patch
import guest_owned_origin as g
import origin_renderer_derivatives as d

MAIN='aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa'; REVOKED='bbbbbbbb-bbbb-4bbb-bbbb-bbbbbbbbbbbb'; EXPIRED='cccccccc-cccc-4ccc-cccc-cccccccccccc'
PROFILE={'main':MAIN,'revoked':REVOKED,'expired':EXPIRED}

def fixture_response(resource):
    body=g.RESOURCES[resource][0]
    return f'MPW4/3 200 {MAIN} 1 {resource} {len(body)}\n'.encode('ascii')+body

def synthetic_png(asset=False):
    def chunk(name,body):return struct.pack('>I',len(body))+name+body+struct.pack('>I',zlib.crc32(name+body))
    rows=[]
    for y in range(360):
        row=bytearray(b'\0')
        for x in range(640):
            color=(22,32,57)
            if 180<=x<460 and 120<=y<240:color=(69,46,115)
            if 250<=x<390 and 150<=y<158:color=(255,255,255)
            if asset and 304<=x<336 and 180<=y<212:color=(24,201,174) if ((x-304)//8+(y-180)//8)%2==0 else (9,110,101)
            row.extend(color)
        rows.append(bytes(row))
    return b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',640,360,8,2,0,0,0))+chunk(b'IDAT',zlib.compress(b''.join(rows)))+chunk(b'IEND',b'')

class OriginTests(unittest.TestCase):
    def test_owned_fixture_asset_and_document(self):
        self.assertEqual(g.sha(g.DOCUMENT),'fa59bf5458a63fa77b03d5281fa9af3fdca14235a56fa942b961667197f72113')
        self.assertEqual(g.asset_valid(g.ASSET),{'width':16,'height':16,'sha256':'6afe44e0aadeee2bc9c0a23a37b06a975d9e6b9b4fa1cc69fee8602fcc4de25d'})
        changed=bytearray(g.ASSET);changed[45]^=1
        with self.assertRaises(ValueError):g.asset_valid(bytes(changed))
    def test_disabled_and_exact_profiles(self):
        self.assertIsNone(g.APPROVED_GUEST_ORIGIN_PROFILE)
        with self.assertRaises(ValueError):g.profile_valid(None)
        with self.assertRaises(ValueError):g.profile_valid({**PROFILE,'expired':MAIN})
        with self.assertRaises(ValueError):g.profile_valid({**PROFILE,'main':g.FOREIGN})
        self.assertEqual(g.profile_valid(PROFILE),PROFILE)
    def test_exact_response_rejects_substitution_or_extra(self):
        r='owned-asset-v1';raw=fixture_response(r)
        self.assertEqual(g.response(raw,MAIN,1,r),g.ASSET)
        for x in (raw+b'X',raw[:-1],raw[:-1]+bytes([raw[-1]^1]),raw.replace(b' 200 ',b' 302 ',1),raw.replace(MAIN.encode(),REVOKED.encode(),1)):
            with self.assertRaises(ValueError):g.response(x,MAIN,1,r)
    def test_exact_receive_sequence_no_io(self):
        calls=[]
        doc='owned-document-v1';asset='owned-asset-v1'
        results=[b'']*5+[fixture_response(doc),fixture_response(asset),b'']
        def fake(wire,cap,fragment=False):calls.append((wire,cap,fragment));return results[len(calls)-1]
        with patch.object(g,'APPROVED_GUEST_ORIGIN_PROFILE',PROFILE),patch.object(g,'guest_only'),patch.object(g,'exchange',side_effect=fake):
            actual=g.receive_owned_origin()
        self.assertEqual(actual[0:2],(g.DOCUMENT,g.ASSET));self.assertEqual(actual[2]['emptyEOFDenials'],6)
        self.assertEqual(calls[5:],[(g.frame(MAIN,1,doc),4224,True),(g.frame(MAIN,1,asset),16512,False),(g.frame(MAIN,1,doc),128,False)])
        self.assertEqual(len(calls),8)
    def test_negative_nonempty_stops(self):
        with patch.object(g,'APPROVED_GUEST_ORIGIN_PROFILE',PROFILE),patch.object(g,'guest_only'),patch.object(g,'exchange',return_value=b'bad') as fake:
            with self.assertRaises(ValueError):g.receive_owned_origin()
            self.assertEqual(fake.call_count,1)
    def test_exact_derivative_identity_and_disabled(self):
        files=d.source_derivatives()
        for name,raw in files.items():
            self.assertEqual(d.sha(raw),d.METADATA[name]['derivedSHA256']);ast.parse(raw)
            with self.assertRaises(ValueError):d.derive(name,b'invalid')
        self.assertIn(b'APPROVED_OWNED_RENDER = False\nAPPROVED_OWNED_ORIGIN_SCENE = False',files['guest_owned_renderer.py'])
    def test_screenshot_requires_actual_asset_pixels(self):
        raw=d.source_derivatives()['owned_render_evidence.py'];m=types.ModuleType('owned_derived');exec(compile(raw,'owned-render-evidence','exec'),m.__dict__)
        prior=synthetic_png(False);current=synthetic_png(True)
        self.assertEqual(m.owned_png(prior)['width'],640)
        with self.assertRaisesRegex(ValueError,'owned-origin-asset-pixel-colors'):m.owned_png(prior,require_asset=True)
        r=m.owned_png(current,require_asset=True);self.assertEqual(r['ownedAssetBrightPixels'],512);self.assertEqual(r['ownedAssetDarkPixels'],512)
        self.assertNotIn('ownedAssetBrightPixels',m.owned_png(current))

if __name__=='__main__':unittest.main()
