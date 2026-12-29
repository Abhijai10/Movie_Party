import os,pty,tempfile,tty,unittest
from pathlib import Path
from unittest.mock import patch
from fresh_serial_evidence import SerialSpool
class FreshSerial(unittest.TestCase):
 def test_actual_owned_pty_two_fresh_records(self):
  with tempfile.TemporaryDirectory() as tmp:
   master,slave=pty.openpty()
   try:
    tty.setraw(slave);p=Path(tmp)/"spool"
    s=SerialSpool.__new__(SerialSpool);s.path=p;s.out=p.open("xb");s.total=0;s.device=Path(os.ttyname(slave))
    s.write(b"exact first\n");s.write(b"exact second\n")
    self.assertEqual(os.read(master,128),b"\nexact first\n\nexact second\n")
    s.close();self.assertEqual(p.read_bytes(),b"\nexact first\n\nexact second\n")
   finally:os.close(master);os.close(slave)
 def test_refused_serial_still_preserves_exact_spool(self):
  with tempfile.TemporaryDirectory() as tmp:
   p=Path(tmp)/"spool";s=SerialSpool.__new__(SerialSpool);s.path=p;s.out=p.open("xb");s.total=0;s.device=Path("/dev/owned-test-unavailable")
   with patch("fresh_serial_evidence.os.open",side_effect=OSError("actual synthetic refused")) as op:
    with self.assertRaises(OSError):s.write(b"proof preserved\n")
    self.assertEqual(op.call_count,2)
   s.close();self.assertEqual(p.read_bytes(),b"\nproof preserved\n")
if __name__=="__main__":unittest.main()
