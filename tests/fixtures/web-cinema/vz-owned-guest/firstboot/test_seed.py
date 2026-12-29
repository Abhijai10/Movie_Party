import base64
import hashlib
import json
import struct
import unittest
import make_seed as m


def directory_record(block, contents, identifier, flag=0):
    r=bytearray(33+len(identifier)+(len(identifier)%2==0))
    r[0]=len(r)
    struct.pack_into("<I",r,2,block);struct.pack_into(">I",r,6,block)
    struct.pack_into("<I",r,10,len(contents));struct.pack_into(">I",r,14,len(contents))
    r[25]=flag;r[32]=len(identifier);r[33:33+len(identifier)]=identifier
    return bytes(r)


def synthetic_iso(inputs):
    # Deliberately minimal parser fixture, not a bootable or deliverable ISO.
    data=bytearray(36*2048)
    for idx,kind in [(16,1),(17,2),(18,255)]:
        off=idx*2048;data[off:off+7]=bytes([kind])+b"CD001\x01"
    data[16*2048+40:16*2048+72]=b"CIDATA".ljust(32,b" ")
    off=17*2048
    data[off+40:off+72]="CIDATA".ljust(16," ").encode("utf-16be")
    data[off+88:off+91]=b"%/E"
    folder=bytearray(2048)
    entries=[directory_record(20,folder,b"\x00",2),directory_record(20,folder,b"\x01",2)]
    next_sector=21
    for name,payload in inputs.items():
        entries.append(directory_record(next_sector,payload,name.encode("utf-16be")))
        data[next_sector*2048:next_sector*2048+len(payload)]=payload
        next_sector+=(len(payload)+2047)//2048
    record=directory_record(20,folder,b"\x00",2);assert len(record)==34
    data[off+156:off+190]=record
    body=b"".join(entries);folder[:len(body)]=body;data[20*2048:21*2048]=folder
    return bytes(data)


class Seed(unittest.TestCase):
    def test_exact_no_credentials_source(self):
        inputs=m.expected_inputs()
        self.assertEqual(set(inputs),{"meta-data","user-data","network-config"})
        self.assertTrue(inputs["user-data"].startswith(b"#cloud-config\n"))
        x=json.loads(inputs["user-data"].split(b"\n",1)[1])
        self.assertEqual(x["network"],{"config":"disabled"})
        self.assertEqual(x["packages"],[])
        self.assertFalse(x["package_update"])
        self.assertFalse(x["package_upgrade"])
        self.assertFalse(x["ssh_pwauth"])
        self.assertTrue(x["disable_root"])
        user=x["users"][0];self.assertTrue(user["lock_passwd"])
        self.assertFalse(user["sudo"]);self.assertEqual(user["groups"],[])
        self.assertEqual(user["ssh_authorized_keys"],[])
        self.assertEqual(user["shell"],"/usr/sbin/nologin")
        self.assertNotIn("passwd",user);self.assertNotIn("password",x)
        files=x["write_files"]
        self.assertEqual(base64.b64decode(files[0]["content"]),m.FIXTURE.read_bytes())
        expected=m.RESOURCE.read_bytes().replace(m.PROFILE_LINE,m.OWNED_PROFILE_LINE)
        self.assertEqual(base64.b64decode(files[1]["content"]),expected)
        self.assertIn(m.PROFILE_LINE,m.RESOURCE.read_bytes())
        self.assertEqual(x["runcmd"],[["/usr/local/libexec/mp-w4-boot-proof"]])
        self.assertEqual(x["power_state"]["mode"],"poweroff")

    def test_exact_joliet(self):
        inputs=m.expected_inputs();image=synthetic_iso(inputs)
        out=m.verify_joliet_bytes(image,inputs)
        self.assertEqual(out["exactFiles"],{k:hashlib.sha256(v).hexdigest() for k,v in inputs.items()})

    def test_exact_trailing_nul_padding_not_internal_nul(self):
        inputs=m.expected_inputs();image=bytearray(synthetic_iso(inputs))
        image[16*2048+40:16*2048+72]=b"CIDATA".ljust(32,b"\0")
        image[17*2048+40:17*2048+72]="CIDATA".ljust(16,"\0").encode("utf-16be")
        self.assertEqual(m.verify_joliet_bytes(image,inputs)["volume"],"CIDATA")
        image[16*2048+43]=0
        with self.assertRaises(AssertionError):m.verify_joliet_bytes(image,inputs)

    def test_refuse_wrong_label_and_extra_file(self):
        inputs=m.expected_inputs();image=bytearray(synthetic_iso(inputs))
        image[16*2048+40:16*2048+72]=b"OTHER".ljust(32,b" ")
        with self.assertRaises(AssertionError):m.verify_joliet_bytes(image,inputs)
        with self.assertRaises(AssertionError):m.verify_joliet_bytes(synthetic_iso({**inputs,"extra":b"x"}),inputs)

    def test_refuse_malformed_directory_or_payload(self):
        inputs=m.expected_inputs();image=bytearray(synthetic_iso(inputs))
        image[20*2048+0]=1
        with self.assertRaises(AssertionError):m.verify_joliet_bytes(image,inputs)
        with self.assertRaises(AssertionError):m.verify_joliet_bytes(synthetic_iso({**inputs,"meta-data":b"wrong"}),inputs)

if __name__=="__main__":unittest.main(verbosity=2)
