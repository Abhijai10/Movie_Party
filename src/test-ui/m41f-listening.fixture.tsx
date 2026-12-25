// Local instrumented listening/chat fixture. Generated audio only, no RTC,
// actual devices, peer traffic, provider, clipboard or OS notification.
import { createRoot } from "react-dom/client";
import { useEffect,useState } from "react";
import { mockIPC,mockWindows } from "@tauri-apps/api/mocks";
import { useCallListening } from "../call/listening";
import { CallTile } from "../overlays/CallTile";
import { createCallTileSessionState,type CallTileSessionState } from "../overlays/callTileState";
import { CallVideoSurface } from "../call/CallVideoSurface";
import { CallListeningControls,RoomCallAudio } from "../call/RoomCallAudio";
import type { PeerCallView } from "../call/peerMesh";
import { ChatCompose } from "../components/mp/ChatOverlay";
import { useRoomChat } from "../chat/useRoomChat";
import { providerRoomSnapshot } from "./room-fixture-state";
import type { AppSnapshot } from "../backend/appRuntime";
import "../styles.css";

const names=[{id:"guest",displayName:"Fixture guest"},{id:"third",displayName:"Fixture third"}];
const actualSink=Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype,"setSinkId")?.value as ((this:HTMLMediaElement,id:string)=>Promise<void>)|undefined;
const instrument={supported:typeof actualSink==="function",calls:[] as string[],release:[] as (()=>void)[],hold:false,
  tileChanges:0,chatMode:"accept",chatIds:[] as string[],chatRelease:undefined as (()=>void)|undefined};
Object.assign(window,{fListening:instrument});
if(actualSink){
  const sinks=new WeakMap<HTMLMediaElement,string>();
  Object.defineProperty(HTMLMediaElement.prototype,"sinkId",{configurable:true,get(){return sinks.get(this as HTMLMediaElement)??"";}});
  HTMLMediaElement.prototype.setSinkId=async function(id:string){
    instrument.calls.push(id);
    if(id==="fixture-a"&&instrument.hold)await new Promise<void>(resolve=>instrument.release.push(resolve));
    if(id==="fixture-b")throw new DOMException("Owned output refused","NotAllowedError");
    if(id==="")await actualSink.call(this,id);
    sinks.set(this,id);
  };
}
Object.defineProperty(navigator.mediaDevices,"enumerateDevices",{configurable:true,value:()=>Promise.resolve([
  {kind:"audiooutput",deviceId:"fixture-a",label:"Fixture output A"},
  {kind:"audiooutput",deviceId:"fixture-b",label:"Fixture output B"},
])});
let s:AppSnapshot={...providerRoomSnapshot,providerContent:null,provider:{...providerRoomSnapshot.provider,url:null},room:{...providerRoomSnapshot.room,roomId:"owned-listening",active:true}};
let sequence=0;
const emit=()=>{s={...s,revision:++sequence+10};window.dispatchEvent(new Event("fixture-snapshot"));return s;};
const committed=new Set<string>();
mockWindows("main");
mockIPC(async(name,args)=>{
  if(name!=="send_chat_message")return s;
  const a=args as {messageId:string;roomId:string;roomGeneration:number;body:string};
  instrument.chatIds.push(a.messageId);
  if(a.roomId!==s.room.roomId||a.roomGeneration!==s.sessionGeneration)throw Error("MP-CHAT-009 wrong room");
  if(instrument.chatMode==="refuse")throw Error("MP-CHAT-012 refused");
  if(instrument.chatMode==="lose"){
    committed.add(a.messageId);
    throw Error("MP-CHAT-011 acknowledged response lost");
  }
  const before=s;
  if(instrument.chatMode==="late")await new Promise<void>(resolve=>{instrument.chatRelease=resolve;});
  const entry={id:a.messageId,body:a.body,sender:"Synthetic local",createdHostTimeUs:1};
  if(before.room.roomId!==s.room.roomId||before.sessionGeneration!==s.sessionGeneration)
    return {...before,chat:[...before.chat,entry]};
  if(!s.chat.some(m=>m.id===a.messageId)){
    s={...s,chat:[...s.chat,entry]};committed.add(a.messageId);
  }
  return emit();
},{shouldMockEvents:true});

function Fixture(){
  const [snapshot,setSnapshot]=useState(s),[started,start]=useState(false),[peers,setPeers]=useState<PeerCallView[]>([]),[draft,setDraft]=useState(""),[preview,setPreview]=useState(true),[tile,setTile]=useState(createCallTileSessionState);
  const changeTile=(value:CallTileSessionState)=>{instrument.tileChanges++;setTile(value);};
  const scope=String(snapshot.sessionGeneration)+":"+(snapshot.room.roomId??"");
  const listening=useCallListening(scope,names.map(x=>x.id));
  const chat=useRoomChat(snapshot,setSnapshot);
  useEffect(()=>{
    const changed=()=>{setSnapshot(s);};window.addEventListener("fixture-snapshot",changed);
    return()=>{window.removeEventListener("fixture-snapshot",changed);};
  },[]);
  useEffect(()=>{
    if(!started)return;
    const ctx=new AudioContext({sampleRate:48000});
    const live=names.map(({id},index)=>{
      const osc=ctx.createOscillator(),gain=ctx.createGain(),dest=ctx.createMediaStreamDestination(),analyser=ctx.createAnalyser();
      osc.frequency.value=440+index*220;gain.gain.value=.02;osc.connect(gain);gain.connect(dest);gain.connect(analyser);osc.start();
      const canvas=document.createElement("canvas");canvas.width=160;canvas.height=90;
      const paint=canvas.getContext("2d");if(!paint)throw Error("fixture canvas missing");
      let frame=0;const draw=()=>{paint.fillStyle=frame++%2?"#205080":"#804020";paint.fillRect(0,0,160,90);};
      draw();const timer=window.setInterval(draw,66);
      const video=canvas.captureStream(15).getVideoTracks()[0];if(video)dest.stream.addTrack(video);
      return {id,osc,dest,analyser,timer};
    });
    void ctx.resume();
    Object.assign(window,{fAudioEnergy:()=>live.map(({id,analyser})=>{
      const data=new Float32Array(analyser.fftSize);analyser.getFloatTimeDomainData(data);
      return {id,energy:data.reduce((n,s)=>n+s*s,0)/data.length};
    })});
    setPeers(live.map(({id,dest})=>({deviceId:id,state:"connected",offerer:false,stream:dest.stream,errorCode:null,diagnostic:null,stats:null})));
    return()=>{live.forEach(({osc,dest,timer})=>{window.clearInterval(timer);osc.stop();dest.stream.getTracks().forEach(t=>{t.stop();});});void ctx.close();};
  },[started]);
  return <main>
    <button id="start-synthetic-listening" onClick={()=>{start(true)}}>Start synthetic listening</button>
    <button id="new-listening-room" onClick={()=>{
      s={...s,room:{...s.room,roomId:"owned-successor"},sessionGeneration:s.sessionGeneration+1,chat:[]};
      emit();
    }}>New room</button>
    <output id="f-listening-proof" data-volume-a={listening.volumes.guest??1} data-volume-b={listening.volumes.third??1} data-output={listening.outputId} data-delivery={chat.delivery??""} data-history={snapshot.chat.length} data-committed={committed.size} data-unread={String(chat.unread)}/>
    <button id="hide-synthetic-previews" onClick={()=>{setPreview(false);}}>Hide previews</button>
    {preview&&peers[0]&&<CallTile peerName="Fixture guest" remoteConnected remoteStream={peers[0].stream}
      localStream={peers[1]?.stream??null} session={tile} onSessionChange={changeTile}/>}
    {preview&&peers.map(peer=><CallVideoSurface key={peer.deviceId} stream={peer.stream} className="f-owned-preview" label={peer.deviceId}/>)}
    <CallListeningControls listening={listening} peers={peers} names={names}/>
    <RoomCallAudio peers={peers} listening={listening}/>
    <ChatCompose draft={draft} isDraftTooLong={false} delivery={chat.delivery} onRetry={chat.retry} onDraftChange={setDraft}
      onSubmit={event=>{event.preventDefault();if(chat.submit(draft))setDraft("");}} onClose={()=>undefined}/>
  </main>;
}
const root=document.getElementById("root");if(!root)throw Error("fixture root failed");createRoot(root).render(<Fixture/>);
