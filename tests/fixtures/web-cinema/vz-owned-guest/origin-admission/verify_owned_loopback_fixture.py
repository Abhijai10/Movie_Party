#!/usr/bin/env python3
"""Independent developer harness: four exact invocation-owned loopback listeners.
No arbitrary origins, DNS, provider, VM, product, credentials or external traffic.
The separately compiled Swift child sees just the fixed fixture nonce/ports;
macOS sandbox restricts its outgoing connections to the two actual owned ports.
"""
import base64
import hashlib
import json
import os
import pathlib
import secrets
import socket
import stat
import subprocess
import sys
import threading
import time

DOCUMENT = b'<!doctype html><title>Owned</title><main>MPW4-OWNED-FINITE-ORIGIN-V1</main>'
ASSET = base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/4GoAAAAASUVORK5CYII=')


def insist(condition, label):
    if not condition:
        raise RuntimeError(label)


class Listener:
    def __init__(self, family, name, token):
        self.family, self.name, self.token = family, name, token
        self.host = '127.0.0.1' if family == socket.AF_INET else '::1'
        self.socket = socket.socket(family, socket.SOCK_STREAM)
        if family == socket.AF_INET6:
            self.socket.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        self.socket.bind((self.host, 0))
        self.socket.listen(4)
        self.socket.settimeout(.05)
        self.port = self.socket.getsockname()[1]
        self.stop = threading.Event()
        self.lock = threading.Lock()
        self.contacts, self.active = 0, 0
        self.frames, self.errors = [], []
        self.worker = threading.Thread(target=self.serve, name='owned-'+name, daemon=False)
        self.worker.start()

    def serve(self):
        while not self.stop.is_set():
            try:
                client, peer = self.socket.accept()
            except socket.timeout:
                continue
            except OSError:
                if not self.stop.is_set():
                    with self.lock:
                        self.errors.append('accept')
                break
            with self.lock:
                self.contacts += 1
                index = self.contacts
                self.active += 1
            try:
                insist(peer[0] == self.host, 'non-loopback peer')
                with client:
                    client.settimeout(.75)
                    if self.name.startswith('deny'):
                        # Count every connection independently, including any
                        # prohibited probe which never sends an application byte.
                        continue
                    resource = 'owned-document-v1' if self.name == 'document' else 'owned-asset-v1'
                    expected = f'MPW4/2 {self.token} {resource}\n'.encode('ascii')
                    received = bytearray()
                    while True:
                        block = client.recv(128)
                        if not block:
                            break
                        received.extend(block)
                        insist(len(received) <= len(expected) and expected.startswith(received), 'unexpected frame')
                    insist(received == expected, 'wrong frame/EOF')
                    body = DOCUMENT if self.name == 'document' else ASSET
                    full = f'MPW4/2 200 {self.token} {resource} {len(body)}\n'.encode('ascii') + body
                    if self.name == 'document' and index == 2:
                        label = 'redirect'
                        # Synthetic refusal, never an actual URL or host address.
                        client.sendall(b'MPW4/2 302 REFUSE-NEW-DESTINATION\n')
                    elif self.name == 'document' and index == 3:
                        label = 'partial-deadline'
                        client.sendall(full[:1])
                        self.stop.wait(.85)
                    else:
                        insist(index == 1, 'unexpected extra connection')
                        label = 'exact'
                        # Deliberately fragmented actual response.
                        client.sendall(full[:7]); client.sendall(full[7:])
                        client.shutdown(socket.SHUT_WR)
                    with self.lock:
                        self.frames.append({'kind':label, 'requestBytes':len(expected), 'requestSHA256':hashlib.sha256(received).hexdigest()})
            except (OSError, RuntimeError) as error:
                with self.lock:
                    self.errors.append(type(error).__name__+':'+str(error))
            finally:
                client.close()
                with self.lock:
                    self.active -= 1

    def read(self):
        with self.lock:
            return {'contacts':self.contacts,'active':self.active,'frames':list(self.frames),'errors':list(self.errors)}

    def liveness(self):
        # Independent supervisor liveness, not the child or admitted connector.
        before = self.read()['contacts']
        with socket.socket(self.family, socket.SOCK_STREAM) as sock:
            sock.settimeout(.3)
            sock.connect((self.host, self.port))
        deadline = time.monotonic()+.5
        while time.monotonic() < deadline:
            if self.read()['contacts'] == before+1:
                return
            time.sleep(.01)
        raise RuntimeError('canary not independently live')

    def finish(self):
        self.stop.set(); self.socket.close(); self.worker.join(1.5)
        insist(not self.worker.is_alive(), 'owned listener did not stop')
        insist(self.read()['active'] == 0, 'owned listener client still active')


def run(binary, expected):
    path = pathlib.Path(binary)
    s = path.lstat()
    insist(path.is_absolute() and path.resolve()==path and stat.S_ISREG(s.st_mode) and s.st_nlink==1 and s.st_uid==os.getuid() and s.st_size<2_000_000, 'exact owned binary identity')
    actual = hashlib.sha256(path.read_bytes()).hexdigest()
    insist(actual==expected and len(expected)==64, 'binary SHA mismatch')
    token = secrets.token_hex(16)
    listeners=[]
    try:
        for family, name in [(socket.AF_INET,'document'), (socket.AF_INET6,'asset'), (socket.AF_INET,'deny4'), (socket.AF_INET6,'deny6')]:
            listeners.append(Listener(family, name, token))
        doc, asset, deny4, deny6 = listeners
        insist(len({x.port for x in listeners})==4, 'ambiguous port identity')
        for listener in (deny4,deny6):
            listener.liveness()
        before=[x.read() for x in listeners]
        insist([x['contacts'] for x in before]==[0,0,1,1], 'bad preflight contacts')
        # SBPL exact destination ports, only literal loopback. No outbound
        # service, external IP, file write, other port, or provider grant.
        profile='(version 1) (allow default) (deny file-write*) (deny network*) '+f'(allow network-outbound (remote ip "localhost:{doc.port}") (remote ip "localhost:{asset.port}"))'
        args=['/usr/bin/sandbox-exec','-p',profile,str(path),'--reviewed-owned-loopback',token]+[str(x.port) for x in listeners]
        p=subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                         env={'PATH':'/usr/bin:/bin','HOME':'/var/empty','LANG':'C'}, timeout=8)
        insist(len(p.stdout)+len(p.stderr)<=8192,'child output bound')
        # Let the one deliberate partial-response listener finish naturally.
        stop=time.monotonic()+1.2
        while time.monotonic()<stop and any(x.read()['active'] for x in listeners):
            time.sleep(.01)
        after=[x.read() for x in listeners]
        for listener in (deny4,deny6):
            listener.liveness()
        final=[x.read() for x in listeners]
        report={'schema':'MPW4-OWNED-LOOPBACK-FIXTURE/1','binarySHA256':actual,'policy':'exact two owned localhost outbound ports only, deny network otherwise and file writes',
                'childExit':p.returncode,'childStdout':p.stdout.decode('utf-8','replace'),'childStderr':p.stderr.decode('utf-8','replace'),
                'before':before,'duringOwnedChild':after,'afterIndependentLiveness':final,'externalProvider':False,'networkScope':'four invocation-owned loopback listeners only'}
        print(json.dumps(report,sort_keys=True),flush=True)
        insist(p.returncode==0 and not p.stderr,'child/OS sandbox refused')
        insist(p.stdout.endswith(b'OWNED_LOOPBACK_CHILD_PASS positive=2 redirectRefused=1 deadlineRefused=1 deniedOS=4 external=0 dns=0 provider=0 guest=0\n'),'child did not complete exact contract')
        insist([x['contacts'] for x in after]==[3,1,1,1], 'unexpected actual connection count')
        insist([x['contacts'] for x in final]==[3,1,2,2], 'post-liveness count')
        insist([x['kind'] for x in after[0]['frames']]==['exact','redirect','partial-deadline'],'document frame sequence')
        insist([x['kind'] for x in after[1]['frames']]==['exact'],'asset frame sequence')
        insist(all(not x['errors'] and x['active']==0 for x in final), 'listener failure/nonquiescence')
    finally:
        for listener in listeners:
            listener.finish()
    print('OWNED_LOOPBACK_INDEPENDENT_PASS exactPositive=2 exactRefused=2 extraDeniedContacts=0 bothCanariesLiveBeforeAfter=true cleanStop=true',flush=True)


if __name__=='__main__':
    insist(len(sys.argv)==3,'requires exact owned binary and SHA')
    run(sys.argv[1],sys.argv[2])
