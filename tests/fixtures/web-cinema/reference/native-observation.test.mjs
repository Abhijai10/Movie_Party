import test from "node:test";import assert from "node:assert/strict";
import {validateStep} from "./native-observation.mjs";
const room="a".repeat(64),sha="b".repeat(64),base={seq:4,room,sha,action:"seek",positions:[1194,1206],target:1200};
test("two observed native positions are bound to one exact source, room and sequenced action",()=>{validateStep(base,3,room,sha);
 for(const change of [{seq:3},{room:sha},{sha:room},{action:"play"},{positions:[1200]},{positions:[1200,10]},{target:1201},{positions:[NaN,1200]},{extra:"x"}]){
  assert.throws(()=>validateStep({...base,...change},3,room,sha));
 }});
test("teardown accepts no leftover position and no subsequent step",()=>{const m={...base,seq:5,action:"leave",target:0,positions:[]};
 validateStep(m,4,room,sha);assert.throws(()=>validateStep({...m,positions:[0,0]},4,room,sha));
 assert.throws(()=>validateStep({...m,seq:6},5,room,sha));});
