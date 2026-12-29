import copy,unittest
from guest_signed_closure import expected_state,parse_sig,identity_bytes,read_rows
class SignedClosureProof(unittest.TestCase):
 def setUp(self):
  self.before={("prior"+str(i),"0","1","1","aarch64") for i in range(442)}
  rows=[{"identity":["new"+str(i),"0","1","1","aarch64"],"action":"dependency"} for i in range(180)]
  rows.extend({"identity":["prior"+str(i),"0","2","1","aarch64"],"action":"upgrade",
               "replaces":["prior"+str(i),"0","1","1","aarch64"]} for i in range(5))
  self.lock={"packages":rows}
 def test_exact_diff(self):
  r=expected_state(self.before,self.lock);self.assertEqual(len(r),622)
  self.assertNotIn(("prior0","0","1","1","aarch64"),r)
  self.assertIn(("prior0","0","2","1","aarch64"),r)
  self.assertEqual(read_rows(identity_bytes(r),622),r)
 def test_wrong_replacement_and_duplicate_inbound(self):
  for bad in (("prior90","0","1","1","aarch64"),("prior0","0","3","1","aarch64")):
   x=copy.deepcopy(self.lock);x["packages"][180]["replaces"]=list(bad)
   with self.assertRaises(ValueError):expected_state(self.before,x)
  x=copy.deepcopy(self.lock);x["packages"][1]=x["packages"][0]
  with self.assertRaises(ValueError):expected_state(self.before,x)
 def test_signatures_only_full_positive(self):
  paths=["/p001.rpm","/p002.rpm"];correct=b"/p001.rpm: digests signatures OK\n/p002.rpm: digests signatures OK\n"
  parse_sig(correct,paths)
  for b in (correct.replace(b"digests signatures",b"digests"),correct.replace(b"signatures OK",b"SIGNATURES NOT OK"),
            correct.splitlines()[0]+b"\n",correct+correct,correct.replace(b"p002.rpm",b"p003.rpm")):
   with self.assertRaises(ValueError):parse_sig(b,paths)
if __name__=="__main__":unittest.main()
