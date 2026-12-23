#!/usr/bin/env bash
# Immutable mode is separate from intentionally failing hostile gates.
# A hostile run must return nonzero on ANY TCP connection, even with no HTTP.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
[[ "$(uname -s)" == Darwin ]] || { echo "macOS required"; exit 2; }
[[ -n "${TMPDIR:-}" && -d "$TMPDIR" ]] || { echo "Use approved isolated scratch directory"; exit 2; }
# Even a borderless nonactivating WebKit window can visibly flash on the
# physical display during native composition. Never run unattended.
if [[ "${1:-}" != "--allow-native-window" ]]; then
  echo "Requires explicit Mac owner approval for a visible native window; not an unattended gate."
  exit 2
fi
shift
mode="${1:-immutable}"
case "$mode" in immutable|hostile|hostile-header-only);; *) exit 2;; esac
tmp="$(mktemp -d "$TMPDIR/mp-m37b-native.XXXXXX")"
mkdir "$tmp/rules" "$tmp/cache"
# Always use the SDK matching the selected Xcode, not an unrelated newer CLT SDK.
sdk="${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path)}"
xcrun clang -isysroot "$sdk" -DMP_WEB_CINEMA_FIXTURE -fobjc-arc -fblocks -fmodules -fmodules-cache-path="$tmp/cache" \
  -framework AppKit -framework WebKit "$root/tests/fixtures/web-cinema/M37BNativeCheck.m" -o "$tmp/check"
python3 - "$tmp/check" "$root/src-tauri/tests/fixtures/movie_party_test_with_audio_320x240.mp4" "$tmp/rules" "$mode" <<'PY2'
import socket,subprocess,sys,threading,selectors
count=[];end=threading.Event();mux=selectors.DefaultSelector()
names=["script-fetch","image","localhost-image","frame","stylesheet","prefetch","navigation","popup"]
servers=[]
for name in names:
    listener=socket.socket();listener.bind(("127.0.0.1",0));listener.listen()
    listener.setblocking(False);mux.register(listener,selectors.EVENT_READ,name);servers.append(listener)
def accept():
    while not end.is_set():
        for key,_ in mux.select(.1):
            try:conn,_=key.fileobj.accept()
            except BlockingIOError:continue
            conn.settimeout(.35)
            try:raw=conn.recv(2048)
            except TimeoutError:raw=b""
            # Exact synthetic request lines only, no user credentials/traffic.
            line=raw.split(b"\r\n",1)[0].decode("ascii","replace")
            count.append((key.data,line if line else "<connection without request>"))
            conn.close()
worker=threading.Thread(target=accept);worker.start()
try:
    result=subprocess.run([*sys.argv[1:],*[str(s.getsockname()[1]) for s in servers]],timeout=65,check=False)
finally:
    end.set();worker.join();mux.close()
    for s in servers:s.close()
print("M37B",sys.argv[-1],"forbidden loopback TCP connections:",len(count),"synthetic destinations:",count)
assert not count,"Native child reached loopback tripwire; strict isolation FAILED"
if result.returncode==0: print("M37B",sys.argv[-1],"fixture assertions passed; this is not a production approval")
raise SystemExit(result.returncode)
PY2
