import { useEffect, useRef } from "react";
import type { PeerCallView } from "./peerMesh";
import { useCallDeviceInventory,type CallDeviceInventory } from "./mediaDevices";
import { idleListening, type Listening } from "./listening";
import { settingsSelectClass } from "../components/mp/classTokens";

function PeerAudio({ deviceId,stream,volume,listening }: {deviceId:string;stream:MediaStream;volume:number;listening:Listening}) {
  const ref=useRef<HTMLAudioElement>(null);
  const hasAudio=stream.getAudioTracks().some(track=>track.readyState==="live");
  const {outputId,reportOutput}=listening;
  useEffect(()=>{
    const audio=ref.current;
    if(!audio||!hasAudio)return;
    const owner=new AbortController();
    const current=()=>!owner.signal.aborted;
    // Output change creates exactly one successor element; an obsolete sink
    // prompt cannot unmute or route its detached predecessor's stream.
    audio.muted=true;
    audio.srcObject=stream;
    void (async()=>{
      try{
        if(typeof audio.setSinkId==="function")await audio.setSinkId(outputId);
        else if(outputId)throw Error("unsupported output");
        if(!current())return;
        audio.muted=false;
        await audio.play();
        if(current())reportOutput(deviceId,outputId,false);
      }catch{
        if(current()){audio.muted=true;reportOutput(deviceId,outputId,true);}
      }
    })();
    return()=>{owner.abort();audio.muted=true;audio.srcObject=null;};
  },[deviceId,stream,hasAudio,outputId,reportOutput]);
  useEffect(()=>{if(ref.current)ref.current.volume=volume;},[volume]);
  return <audio ref={ref} autoPlay />;
}

export function RoomCallAudio({ peers, listening=idleListening }: { peers: PeerCallView[]; listening?:Listening }) {
  return peers.map(({ deviceId, stream }) => <PeerAudio key={deviceId+":"+listening.outputId}
    deviceId={deviceId} stream={stream} volume={listening.volumes[deviceId]??1} listening={listening}/>);
}

export function CallOutputChoice({listening,inventory}:{listening:Listening;inventory?:CallDeviceInventory|null}){
  const supported=typeof HTMLMediaElement!=="undefined"&&typeof HTMLMediaElement.prototype.setSinkId==="function";
  const own=useCallDeviceInventory(supported&&inventory===undefined);
  const devices=(inventory===undefined?own:inventory)?.outputs??[];
  return <div>
    <select className={settingsSelectClass} aria-label="Call output device"
      value={listening.outputId} disabled={!supported&&!listening.outputId}
      onChange={e=>{listening.chooseOutput(e.target.value);}}>
      <option value="">System default</option>
      {listening.outputId&&!devices.some(d=>d.deviceId===listening.outputId)&&<option disabled value={listening.outputId}>Unavailable output</option>}
      {supported&&devices.filter(d=>d.deviceId&&d.deviceId!=="default").map((d,i)=><option key={d.deviceId} value={d.deviceId}>{d.label||"Output "+String(i+1)}</option>)}
    </select>
    {!supported&&<p className="text-xs mp-text-muted">Output selection unavailable.</p>}
    {listening.notice&&<p role="status" className="text-xs mp-text-muted">{listening.notice}</p>}
  </div>;
}

export function CallListeningControls({listening,peers,names}:{listening:Listening;peers:PeerCallView[];names:readonly {id:string;displayName:string}[]}){
  if(!peers.length)return null;
  return <details className="text-xs mp-text-secondary mt-2">
    <summary>Call audio</summary>
    <CallOutputChoice listening={listening}/>
    {peers.map(({deviceId})=><label className="flex items-center justify-between gap-2 mt-1" key={deviceId}>
      {names.find(n=>n.id===deviceId)?.displayName??"Peer"} volume
      <input type="range" min={0} max={100} value={Math.round((listening.volumes[deviceId]??1)*100)}
        onChange={e=>{listening.setVolume(deviceId,Number(e.target.value)/100);}} />
    </label>)}
  </details>;
}
