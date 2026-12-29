import base64,unittest
from guest_inventory_solver import sha,inventory_bytes
from inventory_evidence import parse_evidence

def f(label,b):
    s=base64.b64encode(b).decode();parts=[s[i:i+768] for i in range(0,len(s),768)]
    return [f"MPW4_{label}_BEGIN bytes={len(b)} sha256={sha(b)} chunks={len(parts)}"]+[f"MPW4_{label}_PART {i} {x}" for i,x in enumerate(parts)]+[f"MPW4_{label}_END"]

def fixture(metadata_exit=0):
    inv=inventory_bytes(("\n".join(f"stock{i}\t0\t1\t1.fc45\taarch64" for i in range(10))+"\n").encode())
    out=f("RPM_INVENTORY",inv)+f("DNF_METADATA",b"metadata") + [f"MPW4_DNF_METADATA_EXIT={metadata_exit}"]
    if metadata_exit==0:out+=f("DNF_SOLVE",b"Transaction Summary; Installing 10 Packages; Operation aborted")
    out += ["MPW4_DNF_SOLVE_EXIT="+("1" if metadata_exit==0 else "-1"),"MPW4_RPM_INVENTORY_UNCHANGED sha256="+sha(inv),
            "MPW4_INVENTORY_SOLVER_EVIDENCE_CAPTURED_NO_INSTALL"]
    return "\n".join(out).encode()

class Evidence(unittest.TestCase):
    def test_candidate_not_accepted_closure(self):
        x=parse_evidence(fixture(),True)
        self.assertTrue(x["solverCandidateCaptured"]);self.assertFalse(x["closureAccepted"]);self.assertEqual(x["installedRPMs"],0)
    def test_metadata_refusal_preserved(self):
        x=parse_evidence(fixture(1),True)
        self.assertFalse(x["solverCandidateCaptured"]);self.assertEqual(x["solverExit"],-1);self.assertTrue(x["inventoryUnchanged"])
    def test_truncation_duplication_hash_and_explicit_refusal(self):
        valid=fixture()
        for bad in (valid[:-3],valid+b"\nMPW4_DNF_SOLVE_END",valid.replace(b"MPW4_DNF_SOLVE_PART 0",b"MPW4_DNF_SOLVE_PART 1"),
                    valid+b"\nMPW4_METADATA_UNMOUNT_REFUSED",valid.replace(b"MPW4_RPM_INVENTORY_UNCHANGED",b"MPW4_CHANGED")):
            with self.assertRaises(ValueError):parse_evidence(bad,True)
        with self.assertRaises(ValueError):parse_evidence(valid,False)
if __name__=="__main__":unittest.main(verbosity=2)
