import { useEffect,useRef } from "react";

/** Call audio belongs exclusively to RoomCallAudio. Both self and remote
 * previews are muted and release their element binding on unmount. */
export function CallVideoSurface({stream,className,label}:{stream:MediaStream|null;className:string;label:string}){
  const ref=useRef<HTMLVideoElement>(null);
  useEffect(()=>{
    const video=ref.current;
    if(!video)return;
    video.srcObject=stream;
    if(stream)void video.play().catch(()=>undefined);
    return()=>{video.srcObject=null;};
  },[stream]);
  return <video ref={ref} className={className} muted autoPlay playsInline aria-label={label}/>;
}
