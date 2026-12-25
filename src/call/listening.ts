import { useCallback, useEffect, useRef, useState } from "react";

const outputKey="mp.call.output.v1";
const empty: Record<string,number>={};
const failureNotice="Call output unavailable. Choose another or System default.";
function readOutput(){
  try{return (window.localStorage.getItem(outputKey)??"").slice(0,512);}catch{return "";}
}

export type Listening = {
  outputId:string;
  notice:string;
  volumes:Readonly<Record<string,number>>;
  chooseOutput:(id:string)=>void;
  setVolume:(id:string,volume:number)=>void;
  reportOutput:(peer:string,output:string,failed:boolean)=>void;
};
export const idleListening:Listening={outputId:"",notice:"",volumes:empty,chooseOutput:()=>undefined,setVolume:()=>undefined,reportOutput:()=>undefined};

/** One shell-local owner for receiving audio. Volume state belongs only to
 * the currently authorized room/peer list; output preference stays local.
 * No call choice becomes a peer signal or native movie-volume command. */
export function useCallListening(scope:string,peerIds:readonly string[]):Listening{
  const [outputId,setOutput]=useState(readOutput);
  const [notice,setNotice]=useState("");
  const failures=useRef(new Set<string>());
  const [list,setList]=useState({scope:"",volumes:empty});
  const current=useRef({scope,peerIds,outputId});
  current.current={scope,peerIds,outputId};
  const membership=peerIds.join("\0");
  const previousScope=useRef(scope);
  useEffect(()=>{
    if(previousScope.current!==scope)failures.current.clear();
    previousScope.current=scope;
    for(const id of failures.current)if(!current.current.peerIds.includes(id))failures.current.delete(id);
    setNotice(failures.current.size?failureNotice:"");
    setList(old=>{
      if(old.scope!==scope)return {scope,volumes:empty};
      const values=Object.entries(old.volumes).filter(([id])=>current.current.peerIds.includes(id));
      return values.length===Object.keys(old.volumes).length?old:{scope,volumes:Object.fromEntries(values)};
    });
  },[scope,membership]);
  const chooseOutput=useCallback((id:string)=>{
    if(id.length>512)return;
    current.current.outputId=id;
    setOutput(id);failures.current.clear();setNotice("");
    try{window.localStorage.setItem(outputKey,id)}catch{/* local preference only */}
  },[]);
  const setVolume=useCallback((id:string,volume:number)=>{
    if(!current.current.scope||!current.current.peerIds.includes(id)||!Number.isFinite(volume))return;
    const key=current.current.scope;
    setList(old=>({scope:key,volumes:{...(old.scope===key?old.volumes:empty),[id]:Math.min(1,Math.max(0,volume))}}));
  },[]);
  const reportOutput=useCallback((peer:string,output:string,failed:boolean)=>{
    if(current.current.outputId!==output||!current.current.peerIds.includes(peer))return;
    if(previousScope.current!==current.current.scope){failures.current.clear();previousScope.current=current.current.scope;}
    if(failed)failures.current.add(peer);else failures.current.delete(peer);
    setNotice(failures.current.size?failureNotice:"");
  },[]);
  return {outputId,notice,volumes:list.scope===scope?list.volumes:empty,chooseOutput,setVolume,reportOutput};
}
