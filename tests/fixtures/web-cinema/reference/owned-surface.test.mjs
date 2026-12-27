import test from "node:test";
import assert from "node:assert/strict";
import {bindOwnedSurface} from "./owned-surface.mjs";
const origin="http://127.0.0.1:31001";
function seat(){const frame={},ctx={room:"r",revision:2,lease:"fresh",title:"bars",edition:"original"},state={t:0,s:0};
 const a=bindOwnedSurface({origin,frame,...ctx,now:()=>state.t});
 const sample=(fields={},outer={})=>a.report({origin,source:frame,...outer,data:{kind:"owned-player-observation",...ctx,
   seq:++state.s,event:"sample",serial:0,position:0.1,duration:3,frames:1,paused:true,ranges:[[0,1],[2,3]],...fields}});
 return {a,state,sample};}
test("rejects unreviewed origins and paths; no open, navigation or playback capability",()=>{
 for(const url of ["https://unknown.invalid","http://localhost:80","http://127.0.0.1:1234/path"])assert.throws(()=>bindOwnedSurface({origin:url,frame:{},room:"r",revision:1,lease:"x",title:"x",edition:"x"}));
});
test("requires both intended frame and exact origin, source revision and fresh sequence",()=>{
 const {sample,a}=seat();assert.equal(sample({}, {source:{}}),false);assert.equal(sample({}, {origin:"null"}),false);
 for(const fields of [{revision:1},{room:"other"},{lease:"old"},{seq:0},{duration:NaN},{frames:-1},{paused:null},{ranges:[[-1,0]]}])assert.equal(sample(fields),false);
 assert.equal(a.status,"preparing");assert.equal(sample(),true);assert.equal(sample({seq:1}),false);assert.equal(a.status,"ready");
});
test("mismatched title or edition retires the lease even for the same duration",()=>{
 for(const key of ["title","edition"]){const {sample,a}=seat();sample();assert.equal(sample({[key]:"different"}),false);assert.equal(a.status,"source-changed");assert.equal(sample(),false);assert.equal(a.command("play"),null);}
});
test("rejects stale command results, requires advancing picture for play and two paused clock samples",()=>{
 const {sample,a,state}=seat();sample();assert.equal(a.command("play").serial,1);assert.equal(sample({serial:0}),false);
 sample({serial:1,paused:false});state.t=150;sample({serial:1,paused:false,position:.3});assert.equal(a.status,"waiting");
 sample({serial:1,paused:false,position:.3,frames:3});assert.equal(a.status,"play-confirmed");
 a.command("pause");sample({serial:2,paused:false});state.t=300;sample({serial:2,position:.5,paused:true});assert.equal(a.status,"waiting");
 state.t=475;sample({serial:2,position:.5,paused:true});assert.equal(a.status,"pause-confirmed");
});
test("seek rejects out-of-range/gap; requires matching observed target and completed seek",()=>{
 const {sample,a,state}=seat();sample();assert.equal(a.command("seek",1.5),null);assert.equal(a.command("seek",3.2),null);
 a.command("seek",2.3);sample({serial:1,position:.2});state.t=180;sample({serial:1,position:2.3});assert.equal(a.status,"waiting");
 sample({serial:1,position:2.3,seeked:true});assert.equal(a.status,"seek-confirmed");
});
test("blocked/buffer/ended dispose the operation; silence is not success",()=>{
 for(const event of ["blocked","buffering","ended"]){const {sample,a}=seat();sample();a.command("play");sample({serial:1,event});assert.equal(a.status,event);assert.equal(a.command("play"),null);}
 const {sample,a,state}=seat();sample();a.command("play");state.t=4500;assert.equal(a.status,"unconfirmed");assert.equal(a.command("pause"),null);a.dispose();assert.equal(sample({serial:1}),false);
});
test("no command on stale observation; guest readiness never implied by host sample",()=>{
 const h=seat(),g=seat();h.sample();assert.equal(g.a.command("play"),null);h.state.t=2000;assert.equal(h.a.command("play"),null);
});

test("late normal samples cannot convert a blocked or ended state to success",()=>{
 for(const event of ["blocked","ended"]){const {sample,a}=seat();sample();sample({event});assert.equal(sample(),false);assert.equal(a.command("play"),null);assert.equal(a.retry(),event==="blocked");if(event==="blocked"){assert.equal(sample(),true);assert.equal(a.status,"ready");}}
});

test("metadata without any presented video frame cannot mark this viewer ready",()=>{const {sample,a}=seat();assert.equal(sample({frames:0}),false);assert.equal(a.status,"preparing");assert.equal(a.command("play"),null);sample({frames:1});assert.equal(a.status,"ready");});
