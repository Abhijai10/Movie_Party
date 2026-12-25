import { describe, expect, it } from "vitest";
import { photoDimensions } from "./LocalProfilePhoto";
function png(w:number,h:number) {
  const d=new DataView(new ArrayBuffer(24));
  for (const [offset,value] of ([[0,0x89504e47],[4,0x0d0a1a0a],[8,13],[12,0x49484452],[16,w],[20,h]] as [number,number][])) d.setUint32(offset,value);
  return d.buffer;
}
describe("local profile photo pre-decode bounds",()=>{
  it("accepts bounded PNG and JPEG dimensions",()=>{
    expect(photoDimensions(png(64,120))).toEqual([64,120]);
    const bytes=new Uint8Array(24);bytes.set([255,216,255,192,0,8,8,0,32,0,64,1]);expect(photoDimensions(bytes.buffer)).toEqual([64,32]);
  });
  it("rejects huge compressed claims, wrong formats and truncated headers before decoding",()=>{
    for(const data of [png(30000,20),png(1,0),new ArrayBuffer(23),new ArrayBuffer(2*1024*1024+1),new ArrayBuffer(24)])expect(()=>photoDimensions(data)).toThrow();
  });
});
