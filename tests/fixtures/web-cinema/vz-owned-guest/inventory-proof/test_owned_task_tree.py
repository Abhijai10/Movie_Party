import tempfile,unittest
from pathlib import Path
from guest_signed_closure import child_pids,renderer_token
class TaskTree(unittest.TestCase):
 def test_secondary_thread_process_missing_in_old_walk(self):
  with tempfile.TemporaryDirectory() as d:
   r=Path(d)
   for pid,tid,children in [(100,100,"101"),(100,110,"102"),(101,101,""),(102,102,""),(102,120,"103"),(103,103,""),(999,999,"998")]:
    p=r/str(pid)/"task"/str(tid);p.mkdir(parents=True);(p/"children").write_text(children)
   self.assertEqual(child_pids(100,r,all_threads=False),{101})
   self.assertEqual(child_pids(100,r),{101,102,103})
   self.assertNotIn(999,child_pids(100,r))
 def test_unknown_child_tokens_fail(self):
  with tempfile.TemporaryDirectory() as d:
   p=Path(d)/"100"/"task"/"100";p.mkdir(parents=True);(p/"children").write_text("evil")
   with self.assertRaises(ValueError):child_pids(100,Path(d))
 def test_renderer_command_token_exact(self):
  exe=Path("/usr/lib64/chromium-browser/chromium-browser")
  self.assertTrue(renderer_token(str(exe).encode()+b"\0--type=renderer\0",exe))
  self.assertTrue(renderer_token(str(exe).encode()+b" --type=renderer --foo\0",exe))
  self.assertFalse(renderer_token(str(exe).encode()+b"\0--type=zygote\0",exe))
  self.assertFalse(renderer_token(str(exe).encode()+b"\0--foo=--type=renderer\0",exe))
if __name__=="__main__":unittest.main()
