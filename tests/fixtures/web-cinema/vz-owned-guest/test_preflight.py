import struct
import unittest
from pathlib import Path
import re
from unittest.mock import patch

from qcow2_preflight import parse_header, MAX_RAW_BYTES
import guest_owned_resource as guest


def header(*, version=3, backing=0, size=MAX_RAW_BYTES, encryption=0,
           snapshots=0, feature=0, compatible=0, autoclear=0,
           l1_offset=65536, extension=0, extension_size=0):
    cluster = 65536
    result = bytearray(cluster)
    struct.pack_into(">4sIQIIQIIQQIIQ", result, 0, b"QFI\xfb", version,
                     backing, 0, 16, size, encryption, 1, l1_offset,
                     cluster * 2, 1, snapshots, 0)
    offset = 72
    if version == 3:
        struct.pack_into(">QQQII", result, offset, feature, compatible, autoclear, 4, 104)
        offset = 104
    struct.pack_into(">II", result, offset, extension, extension_size)
    return result


class QcowGate(unittest.TestCase):
    def test_clean_v2_v3(self):
        for version in (2, 3):
            self.assertEqual(parse_header(header(version=version), 4 * 65536)["virtualBytes"],
                             MAX_RAW_BYTES)

    def test_backing_external_encryption_snapshot(self):
        for kwargs in ({"backing": 1}, {"feature": 4}, {"autoclear": 2},
                       {"encryption": 1}, {"snapshots": 1}, {"extension": 0x44415441}):
            with self.subTest(kwargs=kwargs), self.assertRaises(ValueError):
                parse_header(header(**kwargs), 4 * 65536)

    def test_unknown_dirty_or_future_feature(self):
        for kwargs in ({"feature": 1}, {"feature": 2}, {"feature": 1 << 31},
                       {"compatible": 1}, {"extension": 7}):
            with self.subTest(kwargs=kwargs), self.assertRaises(ValueError):
                parse_header(header(**kwargs), 4 * 65536)

    def test_truncated_overflow_range(self):
        for data in (header()[:71], header()[:104], header(size=MAX_RAW_BYTES + 512),
                     header(size=513), header(l1_offset=5 * 65536),
                     header(extension=0x6803F857, extension_size=65520)):
            with self.subTest(length=len(data)), self.assertRaises(ValueError):
                parse_header(data, 4 * 65536)


class GuestGate(unittest.TestCase):
    def setUp(self):
        source = (Path(__file__).parent / "OwnedResourceBroker.swift").read_text()
        self.body = re.search(r'static let body = Data\("""\n(.*?)\n"""\.utf8\)', source,
                              re.S).group(1).encode()

    def test_exact_swift_payload_matches(self):
        self.assertEqual(guest.decode_response(guest.PREFIX + self.body), self.body)

    def test_mutation_trailing_and_wrong_frame_rejected(self):
        for response in (guest.PREFIX + self.body[:-1],
                         guest.PREFIX + self.body + b"x", b"x" + self.body,
                         guest.PREFIX + b"x" + self.body[1:]):
            with self.subTest(length=len(response)), self.assertRaises(ValueError):
                guest.decode_response(response)

    def test_unreviewed_profile_never_opens_socket(self):
        with patch("guest_owned_resource.socket.socket") as fake:
            with self.assertRaisesRegex(ValueError, "unreviewed"):
                guest.receive_owned_resource()
            fake.assert_not_called()


if __name__ == "__main__":
    unittest.main(verbosity=2)
