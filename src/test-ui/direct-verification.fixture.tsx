import { mockLinkResolution } from "./w1LinkMock";
// Only test UI and synthetic IPC. No origin requests, accounts or native app.
import { createRoot } from "react-dom/client";
import { useState, useEffect } from "react";
import { mockIPC } from "@tauri-apps/api/mocks";
import { MotionProvider } from "../components/mp/MotionProvider";
import { DirectVideoLink } from "../components/mp/DirectVideoLink";
import type { AppSnapshot } from "../backend/appRuntime";
import { providerRoomSnapshot } from "./room-fixture-state";
import "../styles.css";
let snap:AppSnapshot = {
  ...structuredClone(providerRoomSnapshot), revision:100,
  directVideo:{mediaId:"direct-v3:"+"a".repeat(64),title:"Video link",durationMs:3000,ready:false,checking:false}
};
let pending:((snapshot:AppSnapshot)=>void) | undefined;
let cancel=0,started=0;
function publish(next:AppSnapshot){
  snap=next;
  window.dispatchEvent(new Event("fixture-direct"));
  return next;
}
mockIPC((command,args)=>{
  if (command === "resolve_link_capability") return mockLinkResolution(args);
  if(command==="supply_direct_video"){
    const scope=(args as {scope?: {sessionGeneration?:number; mediaId?:string}} | undefined)?.scope;
    if(scope?.sessionGeneration!==snap.sessionGeneration||scope.mediaId!==snap.directVideo?.mediaId)throw new Error("wrong current synthetic link scope");
    started++;
    publish({...snap,revision:101,directVideo:{...snap.directVideo as NonNullable<AppSnapshot["directVideo"]>,checking:true,checkId:"opaque-owned-check",progress:{
      totalBytes:10_000_000,verifiedBytes:2_000_000,elapsedMs:2_000,measuredBytesPerSecond:1_000_000,estimatedSeconds:8
    }}});
    return new Promise<AppSnapshot>(resolve=>{pending=resolve;});
  }
  if(command==="cancel_direct_check"){
    if(!args||typeof args!=="object"||!("checkId" in args)||args.checkId!=="opaque-owned-check")throw new Error("wrong synthetic check id");
    cancel++;
    const stale=snap;
    const next=publish({...snap,revision:102,directVideo:{...snap.directVideo as NonNullable<AppSnapshot["directVideo"]>,checking:false,checkId:undefined,progress:undefined}});
    window.setTimeout(()=>pending?.(stale),50);
    return next;
  }
  throw new Error("unexpected synthetic IPC");
});
function Fixture(){
  const [view,set]=useState(snap);
  useEffect(()=>{
    const listener=()=>{set(snap);};
    window.addEventListener("fixture-direct",listener);
    return ()=>{window.removeEventListener("fixture-direct",listener);};
  },[]);
  return <>
    <output id="proof" data-started={started} data-cancelled={cancel} data-revision={view.revision}/>
    <DirectVideoLink sessionGeneration={view.sessionGeneration} room={view.directVideo??undefined} onSnapshot={next=>{set(old=>next.revision>old.revision?next:old);}}/>
  </>;
}
const root=document.getElementById("root");
if(root)createRoot(root).render(<MotionProvider><Fixture/></MotionProvider>);
