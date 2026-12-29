import unittest
from guest_owned_renderer import PipeCDP,ProtocolError,NavigationPending,wait_dom,wait_group_quiet
class Fake:
 def __init__(self,values):self.values=iter(values);self.calls=0
 def snapshot(self,session):
  self.calls+=1;x=next(self.values)
  if isinstance(x,Exception):raise x
  return x
class Clock:
 def __init__(self):self.t=0
 def clock(self):return self.t
 def pause(self,t):self.t+=t
def validate(raw):
 if raw!=b"owned":raise ValueError("owned-dom")
 return {"owned":True}
class OwnedNavigation(unittest.TestCase):
 def test_actual_bug_transition_then_expected_ready(self):
  expected="file:///var/tmp/mpw4-owned-render/owned.html";old="chrome://sandbox/"
  fake=Fake([NavigationPending("undefined"),{"href":old,"ready":"complete","html":"old"},
             {"href":expected,"ready":"loading","html":None},{"href":expected,"ready":"complete","html":"owned"}])
  clk=Clock();r,raw=wait_dom(fake,"x",validate,expected,old,clock=clk.clock,pause=clk.pause)
  self.assertEqual(r,{"owned":True});self.assertEqual(raw,b"owned");self.assertEqual(fake.calls,4)
 def test_unexpected_url_and_wrong_complete_dom_fail_immediately(self):
  for href,html in (("http://unexpected.invalid/","owned"),("file:///var/tmp/mpw4-owned-render/owned.html","wrong")):
   fake=Fake([{"href":href,"ready":"complete","html":html}]);clk=Clock()
   with self.assertRaises(ValueError):wait_dom(fake,"x",validate,"file:///var/tmp/mpw4-owned-render/owned.html","chrome://sandbox/",clock=clk.clock,pause=clk.pause)
   self.assertEqual(fake.calls,1)
 def test_transition_bounded(self):
  fake=Fake([NavigationPending("context")]*10);clk=Clock()
  with self.assertRaisesRegex(ValueError,"actual-render-dom"):wait_dom(fake,"x",validate,"expected","previous",timeout=.5,clock=clk.clock,pause=clk.pause)
  self.assertEqual(fake.calls,3)
 def test_only_specific_protocol_errors_are_transient(self):
  self.assertTrue(ProtocolError(-32000,"Execution context was destroyed.").navigation_transition)
  self.assertFalse(ProtocolError(-32000,"Target closed").navigation_transition)
  self.assertFalse(ProtocolError(-32603,"Execution context was destroyed.").navigation_transition)
 def test_navigation_error_explicit(self):
  c=PipeCDP.__new__(PipeCDP);c.call=lambda *a,**kw:{"errorText":"net::ERR_FILE_NOT_FOUND","frameId":"x"}
  with self.assertRaisesRegex(ValueError,"ERR_FILE_NOT_FOUND"):c.navigate("x","file:///var/tmp/mpw4-owned-render/owned.html")
 def test_snapshot_undefined_only_and_actual_eval_error(self):
  c=PipeCDP.__new__(PipeCDP);c.call=lambda *a,**kw:{"result":{"type":"undefined"}}
  with self.assertRaises(NavigationPending):c.snapshot("x")
  c.call=lambda *a,**kw:{"result":{"type":"undefined"},"exceptionDetails":{"text":"Uncaught"}}
  with self.assertRaisesRegex(ValueError,"evaluation exception"):c.snapshot("x")
 def test_exact_group_delayed_reap(self):
  clk=Clock();seen=[]
  def probe(pid,signal):
   self.assertEqual((pid,signal),(123,0));seen.append(pid)
   if len(seen)==4:raise ProcessLookupError()
  self.assertTrue(wait_group_quiet(123,timeout=1,probe=probe,clock=clk.clock,pause=clk.pause))
  self.assertEqual(len(seen),4)
 def test_still_live_group_remains_red(self):
  clk=Clock();self.assertFalse(wait_group_quiet(123,timeout=.3,probe=lambda pid,sig:None,clock=clk.clock,pause=clk.pause))
 def test_group_permission_is_not_clean(self):
  def probe(pid,sig):raise PermissionError()
  with self.assertRaises(PermissionError):wait_group_quiet(123,probe=probe)
if __name__=="__main__":unittest.main()
