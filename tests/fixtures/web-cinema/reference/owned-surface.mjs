/**
 * Local reference adapter for a developer-owned, same-source fixture. Not
 * registered as a production provider. It cannot navigate or open a URL.
 * Call report only with a real MessageEvent from the trusted host listener.
 */
export function bindOwnedSurface({frame,origin,room,revision,lease,title,edition,now=()=>performance.now()}){
  const endpoint=new URL(origin);
  if(endpoint.protocol!=="http:"||endpoint.hostname!=="127.0.0.1"||endpoint.origin!==origin||!endpoint.port||!frame||
     !room||!Number.isSafeInteger(revision)||revision<1||!lease||!title||!edition) throw Error("Unverified local fixture context");
  let lastSeq=0,lastSerial=0,live=true,pending=null,last=null,baseline=null,status="preparing";
  const envelope=()=>({room,revision,lease,title,edition});
  const finite=x=>typeof x==="number"&&Number.isFinite(x)&&x>=0;
  const reject=()=>false;
  function invalidate(next){pending=null;last=null;baseline=null;status=next;}
  function report(e){
    const d=e.data;
    if(!live||e.source!==frame||e.origin!==origin||!d||d.kind!=="owned-player-observation"||d.lease!==lease||
       d.room!==room||d.revision!==revision||!Number.isSafeInteger(d.seq)||d.seq<=lastSeq)return reject();
    if(d.title!==title||d.edition!==edition){lastSeq=d.seq;invalidate("source-changed");live=false;return false;}
    if(!["sample","buffering","blocked","ended"].includes(d.event)||!Number.isSafeInteger(d.serial)||d.serial<0||
       d.serial!==lastSerial||!finite(d.position)||!finite(d.duration)||d.duration<=0||d.position>d.duration+0.08||
       !Number.isSafeInteger(d.frames)||d.frames<0||typeof d.paused!=="boolean"||!Array.isArray(d.ranges)||d.ranges.length>32||
       !d.ranges.every(r=>Array.isArray(r)&&r.length===2&&r.every(finite)&&r[0]<=r[1]&&r[1]<=d.duration+0.08))return false;
    const t=now();lastSeq=d.seq;
    if(d.event!=="sample"){invalidate(d.event);return true;}
    if(d.frames===0||["ended","blocked","unconfirmed"].includes(status))return false;
    const sample={position:d.position,duration:d.duration,frames:d.frames,paused:d.paused,ranges:d.ranges.map(r=>r.slice()),at:t};
    last=sample;
    if(!pending){if(status==="preparing"||status==="buffering"||status==="blocked")status="ready";return true;}
    if(t>=pending.deadline){invalidate("unconfirmed");return false;}
    if(!baseline){baseline=sample;return true;}
    if(t-baseline.at<100)return true;
    const delta=sample.position-baseline.position;
    const pass=pending.action==="play"?!sample.paused&&delta>0.04&&sample.frames>baseline.frames:
       pending.action==="pause"?sample.paused&&baseline.paused&&Math.abs(delta)<0.025:
       d.seeked===true&&Math.abs(sample.position-pending.target)<0.12&&sample.ranges.some(([a,b])=>pending.target>=a&&pending.target<=b);
    if(pass){status=pending.action+"-confirmed";pending=null;baseline=null;}
    else if(pending.action==="pause"&&!baseline.paused)baseline=sample;
    return true;
  }
  function command(action,target=0){
    const t=now();
    if(!live||!last||pending||t-last.at>1200||!["play","pause","seek"].includes(action)||
       (action==="seek"&&(!finite(target)||!last.ranges.some(([a,b])=>a<=target&&target<=b))))return null;
    lastSerial+=1;pending={action,target,deadline:t+4000};baseline=null;status="waiting";
    return {kind:"owned-player-command",...envelope(),serial:lastSerial,action,target};
  }
  return {report,command,get status(){if(pending&&now()>=pending.deadline)invalidate("unconfirmed");return status;},
    retry(){if(!live||!["blocked","unconfirmed"].includes(status))return false;invalidate("preparing");return true;},
    get observation(){return last?{...last,ranges:last.ranges.map(r=>r.slice())}:null;},
    context:envelope,dispose(){live=false;invalidate("disposed");}};
}
