import { useEffect, useRef } from "react";
import type { PeerCallView } from "./peerMesh";

function PeerAudio({ stream }: { stream: MediaStream }) {
  const ref = useRef<HTMLAudioElement>(null);
  const hasAudio = stream.getAudioTracks().some((track) => track.readyState === "live");
  useEffect(() => {
    const audio = ref.current;
    if (!audio || !hasAudio) return;
    audio.srcObject = stream;
    void audio.play().catch(() => undefined);
    return () => { audio.srcObject = null; };
  }, [stream, hasAudio]);
  return <audio ref={ref} autoPlay />;
}

export function RoomCallAudio({ peers }: { peers: PeerCallView[] }) {
  return peers.map(({ deviceId, stream }) => <PeerAudio key={deviceId} stream={stream} />);
}
