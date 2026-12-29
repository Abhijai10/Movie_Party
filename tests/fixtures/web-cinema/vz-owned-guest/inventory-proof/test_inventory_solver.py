import base64,hashlib,json,os,pathlib,tempfile,unittest
from unittest.mock import patch
import guest_inventory_solver as g

def inventory():
    return ("\n".join(f"stock{i}\t0\t1.0\t1.fc45\taarch64" for i in reversed(range(10)))+"\n").encode()

class Evidence(unittest.TestCase):
    def test_inventory_canonical(self):
        out=g.inventory_bytes(inventory())
        self.assertEqual(out.splitlines(),sorted(inventory().splitlines()))
        for bad in (inventory()+inventory().splitlines()[0]+b"\n",inventory().replace(b"aarch64",b"x86_64"),inventory().replace(b"1.fc45",b"../escape")):
            with self.assertRaises(ValueError):g.inventory_bytes(bad)
    def test_bound_manifest_and_target(self):
        data=json.dumps({"target":g.TARGET,"repos":{"base":{},"updates":{}}},sort_keys=True).encode()
        with self.assertRaises(ValueError):g.validate_manifest(data)
        with patch.object(g,"APPROVED_METADATA_MANIFEST_SHA",hashlib.sha256(data).hexdigest()):
            self.assertEqual(g.validate_manifest(data)["target"],g.TARGET)
            with self.assertRaises(ValueError):g.validate_manifest(data+b"x")
        wrong=json.dumps({"target":"anything","repos":{"base":{},"updates":{}}}).encode()
        with patch.object(g,"APPROVED_METADATA_MANIFEST_SHA",hashlib.sha256(wrong).hexdigest()):
            with self.assertRaises(ValueError):g.validate_manifest(wrong)
    def test_checked_copy_and_no_overwrite(self):
        with tempfile.TemporaryDirectory() as d:
            src=pathlib.Path(d)/"src"; dest=pathlib.Path(d)/"dst";src.write_bytes(b"abc")
            g.checked_copy(src,dest,3,hashlib.sha256(b"abc").hexdigest())
            self.assertEqual(dest.read_bytes(),b"abc")
            with self.assertRaises(FileExistsError):g.checked_copy(src,dest,3,hashlib.sha256(b"abc").hexdigest())
            with self.assertRaises(ValueError):g.checked_copy(src,pathlib.Path(d)/"bad",4,hashlib.sha256(b"abc").hexdigest())
    def test_fixed_serial_frames(self):
        raw=b"owned metadata output"*65
        r,w=os.pipe()
        try:
            g.emit_bytes(w,"DNF_SOLVE",raw);os.close(w);w=-1
            data=os.read(r,65536).decode().splitlines()
            self.assertEqual(data[0],f"MPW4_DNF_SOLVE_BEGIN bytes={len(raw)} sha256={hashlib.sha256(raw).hexdigest()} chunks=3")
            self.assertEqual(data[-1],"MPW4_DNF_SOLVE_END")
            chunks=[]
            for i,line in enumerate(data[1:-1]):
                tag,idx,payload=line.split(" ")
                self.assertEqual(tag,"MPW4_DNF_SOLVE_PART");self.assertEqual(int(idx),i);chunks.append(payload)
            self.assertEqual(base64.b64decode("".join(chunks)),raw)
        finally:
            os.close(r)
            if w>=0:os.close(w)
if __name__=="__main__":unittest.main(verbosity=2)
