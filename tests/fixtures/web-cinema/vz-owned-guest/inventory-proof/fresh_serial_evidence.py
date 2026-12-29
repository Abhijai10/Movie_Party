"""Own guest evidence spool and bounded fresh serial write.
Never keeps a serial descriptor across stock RPM/service lifecycle. No input.
Preserve exact complete record before serial; no duplicate partial-frame retry.
"""
import os,select,stat,time
from pathlib import Path
CAP=1048576
class SerialSpool:
    def __init__(self,spool):
        self.path=Path(spool)
        self.out=os.fdopen(os.open(self.path,os.O_CREAT|os.O_EXCL|os.O_WRONLY|os.O_NOFOLLOW,0o600),"wb")
        self.total=0
        self.device=None
        for name in ("/dev/hvc0","/dev/ttyAMA0","/dev/ttyS0"):
            p=Path(name)
            if p.is_char_device():self.device=p;break
        if self.device is None:self.out.close();raise ValueError("serial-device")
    def write(self,raw):
        # Explicit record delimiter: terminal reset/OSC bytes emitted by
        # agetty must never join the first marker on the same console line.
        if not raw:raise ValueError("serial-empty-record")
        raw=b"\n"+raw
        if self.total+len(raw)>CAP:raise ValueError("serial-spool-cap")
        self.out.write(raw);self.out.flush();os.fsync(self.out.fileno());self.total+=len(raw)
        fd=None
        # Bounded reopen only before any part of this exact frame is written.
        for attempt in (0,1):
            try:
                fd=os.open(self.device,os.O_WRONLY|os.O_NOCTTY|os.O_NONBLOCK);break
            except OSError:
                if attempt:raise
                time.sleep(.05)
        try:
            if not stat.S_ISCHR(os.fstat(fd).st_mode):raise ValueError("serial-character-device")
            view=memoryview(raw);deadline=time.monotonic()+8
            while view:
                left=deadline-time.monotonic()
                if left<=0 or not select.select([],[fd],[],left)[1]:raise TimeoutError("serial-write-deadline")
                try:n=os.write(fd,view)
                except BlockingIOError:continue
                if n<=0:raise ValueError("serial-write")
                view=view[n:]
        finally:os.close(fd)
    def close(self):self.out.close()
