import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {afterEach,describe,expect,it} from "vitest";
import {RUNTIME_LIBRARIES,LICENSE_FILES,verifyNativeRuntime} from "./verify-macos-native.mjs";
const dirs=[];
function fixture(){
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),"mp-closure-")); dirs.push(dir);
  for(const file of RUNTIME_LIBRARIES) fs.writeFileSync(path.join(dir,file),"owned fixture bytes");
  fs.mkdirSync(path.join(dir,"licenses"));
  for(const file of LICENSE_FILES) fs.writeFileSync(path.join(dir,"licenses",file),"license fixture");
  return dir;
}
function inspect(file){
  return {arch:"arm64",deps:["@loader_path/"+path.basename(file),"/usr/lib/libSystem.B.dylib"],rpaths:["/usr/lib/swift"]};
}
afterEach(()=>{for(const dir of dirs.splice(0))fs.rmSync(dir,{recursive:true,force:true});});
describe("portable media closure",()=>{
  it("accepts the exactly declared closed sibling/system set",async()=>{
    expect((await verifyNativeRuntime(fixture(),{inspect})).native).toHaveLength(RUNTIME_LIBRARIES.length);
  });
  it("refuses X11 and any unknown/nonportable link or runpath",async()=>{
    const dir=fixture();
    for(const dep of ["/opt/homebrew/opt/libx11/lib/libX11.6.dylib","@loader_path/missing.dylib","@rpath/unknown.dylib"]){
      await expect(verifyNativeRuntime(dir,{inspect:f=>({...inspect(f),deps:[...inspect(f).deps,dep]})})).rejects.toThrow(/dependency/);
    }
    await expect(verifyNativeRuntime(dir,{inspect:f=>({...inspect(f),rpaths:["/Applications/Xcode.app/toolchain"]})})).rejects.toThrow(/runpath/);
  });
  it("refuses missing or extra libraries, architecture mismatch and missing license",async()=>{
    const dir=fixture();
    await expect(verifyNativeRuntime(dir,{inspect:f=>({...inspect(f),arch:"x86_64"})})).rejects.toThrow(/architecture/);
    const extra=path.join(dir,"extra.dylib"); fs.writeFileSync(extra,"extra");
    await expect(verifyNativeRuntime(dir,{inspect})).rejects.toThrow(/inventory/);fs.unlinkSync(extra);
    fs.unlinkSync(path.join(dir,"licenses",LICENSE_FILES[0]));
    await expect(verifyNativeRuntime(dir,{inspect})).rejects.toThrow();
  });
});
