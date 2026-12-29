"""Unbundled guest-side W4 developer fixture; no runtime activation.

Reads ONE exact owned resource over the dedicated host vsock port. This is
not an HTTP/DNS proxy or a provider transport. Neither URL nor executable
arguments are accepted. No renderer runs before a separately reviewed,
verified guest package/profile and genuine stock sandbox evidence.
"""
import hashlib
import os
from pathlib import Path
import platform
import socket
import sys
import time

HOST_CID = 2
PORT = 45941
REQUEST = b"MPW4/1 owned-card-v1\n"
BODY_LEN = 300
BODY_SHA256 = "99ea542d2eaf5616bb11189a2767bd674fc8a08e7edf01efc4fb6349ac7458d0"
PREFIX = b"MPW4/1 200 300\n"
MAX_RESPONSE = len(PREFIX) + BODY_LEN
APPROVED_GUEST_PROFILE = None


def decode_response(response):
    if len(response) != MAX_RESPONSE or not response.startswith(PREFIX):
        raise ValueError("response-frame")
    body = response[len(PREFIX):]
    if hashlib.sha256(body).hexdigest() != BODY_SHA256:
        raise ValueError("response-body")
    return body


def verify_no_nic_guest():
    if (platform.system() != "Linux" or platform.machine() != "aarch64"
            or os.getuid() == 0 or os.geteuid() != os.getuid()
            or not hasattr(socket, "AF_VSOCK")):
        raise ValueError("guest-identity")
    if {p.name for p in Path("/sys/class/net").iterdir()} != {"lo"}:
        raise ValueError("unexpected-network-device")
    for line in Path("/proc/net/route").read_text().splitlines()[1:]:
        if line.split()[:1] != ["lo"]:
            raise ValueError("unexpected-ipv4-route")


def receive_owned_resource():
    # No command-line opt-in, no ambient configuration, no alternative host.
    if APPROVED_GUEST_PROFILE is None:
        raise ValueError("unreviewed-guest-profile")
    verify_no_nic_guest()
    deadline = time.monotonic() + 1.0
    with socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM) as s:
        def remaining():
            budget = deadline - time.monotonic()
            if budget <= 0:
                raise TimeoutError("resource-deadline")
            s.settimeout(budget)
        remaining()
        s.connect((HOST_CID, PORT))
        remaining()
        s.sendall(REQUEST)
        s.shutdown(socket.SHUT_WR)
        result = bytearray()
        while True:
            remaining()
            chunk = s.recv(MAX_RESPONSE - len(result) + 1)
            if not chunk:
                break
            result.extend(chunk)
            if len(result) > MAX_RESPONSE:
                raise ValueError("response-size")
    return decode_response(bytes(result))


if __name__ == "__main__":
    if len(sys.argv) != 1:
        raise SystemExit("REFUSED: unexpected arguments")
    try:
        body = receive_owned_resource()
        # No browser launch or output file is authorized by this receipt.
        print(f"OWNED_RESOURCE_ONLY bytes={len(body)} sha256={hashlib.sha256(body).hexdigest()}")
    except (ValueError, OSError) as exc:
        raise SystemExit("REFUSED: " + str(exc)) from None
