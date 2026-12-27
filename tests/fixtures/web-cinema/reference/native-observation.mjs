// Test-only rendezvous over this process's anonymous stdin/stdout; never exposed to a page.
import assert from "node:assert/strict";
import {createInterface} from "node:readline";
const steps=["ready","play","pause","seek","leave"];
export function validateStep(m,index,room,sha){
 if(!m||Object.keys(m).sort().join(",")!=="action,positions,room,seq,sha,target"||!(/^[0-9a-f]{64}$/).test(room)||!(/^[0-9a-f]{64}$/).test(sha)||
  m.seq!==index+1||m.room!==room||m.sha!==sha||index>=steps.length||m.action!==steps[index])throw Error("Unbound or out-of-order native step");
 if(!Array.isArray(m.positions)||m.positions.length!==(m.action==="leave"?0:2)||!m.positions.every(p=>Number.isSafeInteger(p)&&p>=0&&p<=4100)||
  (m.action==="play"&&!m.positions.every(p=>p>0))||
  (m.action==="seek"&&(m.target!==1200||!m.positions.every(p=>Math.abs(p-m.target)<=120)))||
  (m.action!=="seek"&&m.target!==0))throw Error("Native observation does not meet this fixture step");
}
export async function observeNative({room,sha,seats,view,both}){
 const input=createInterface({input:process.stdin,crlfDelay:Infinity});let i=0;
 try{for await(const line of input){if(line.length>1000)throw Error("Oversize fixture observation");
  const m=JSON.parse(line);validateStep(m,i,room,sha);
  let observations;
  if(m.action==="leave"){
   await Promise.all(seats.map(async p=>{await p.getByRole("button",{name:"Privacy"}).click();
    assert.equal(await p.locator("iframe").count(),0);assert.equal(await p.evaluate(()=>window.rehearsal.send("play",0)),false);}));
   observations=await Promise.all(seats.map(view));
  }else if(m.action==="ready"){observations=await Promise.all(seats.map(view));}
  else observations=await both(m.action,m.target/1000);
  const state=m.action==="leave"?"disposed":m.action==="ready"?"ready":m.action+"-confirmed";
  assert.equal(observations.length,2);assert.notEqual(observations[0].context.lease,observations[1].context.lease);
  const witness=observations.map(s=>{assert.equal(s.context.room,room);assert.equal(s.status,state);assert.equal(s.context.revision,1);
   if(m.action==="leave"){assert.equal(s.obs,null);return {disposed:true};}
   assert.ok(s.obs.frames>0&&Number.isFinite(s.obs.position));
   if(m.action==="seek")assert.ok(Math.abs(s.obs.position*1000-m.target)<120);
   return {frames:s.obs.frames,positionMs:Math.round(s.obs.position*1000),paused:s.obs.paused};});
  process.stdout.write(JSON.stringify({seq:m.seq,room,sha,action:m.action,witness})+"\n");
  if(++i===steps.length)break;
 }assert.equal(i,steps.length,"native stream ended without teardown");}finally{input.close();}
}
