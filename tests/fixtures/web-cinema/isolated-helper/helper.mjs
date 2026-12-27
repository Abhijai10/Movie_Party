// Non-shipping development fixture. No image download, shell evaluation,
// arbitrary image reference, network address, website input or real provider.
import {execFileSync} from "node:child_process";
import {readFileSync} from "node:fs";
import {randomUUID} from "node:crypto";
import {pathToFileURL} from "node:url";
import {withOwnedBroker} from "./broker.mjs";
export const image="mcr.microsoft.com/playwright@sha256:c1fb3770019231be1c20b1c336c79af0ab611759a45e30923f9cbaeb50d73d1c";
export const id="sha256:aa1ee4de01ddf60991cff020fa971382154331b99d184a3f05189830f3d4f4b2";
const tmp="/tmp", limits={ram:1073741824,shm:268435456,pids:150};
export function checked(c,nonce){
 const h=c.HostConfig,n=c.Config;
 const bad=h.Privileged||h.NetworkMode!=="none"||!h.ReadonlyRootfs||n.User!=="1001:1001"||
  c.Image!==id||n.Image!==image||n.Labels?.["org.movieparty.owned-reference"]!==nonce||
  n.Entrypoint?.join("/")!=="/usr/bin/node"||n.Cmd?.[0]!=="-e"||n.Cmd.length!==3||
  (h.CapAdd?.length??0)!==0||h.CapDrop?.length!==1||h.CapDrop[0]!=="ALL"||
  !h.SecurityOpt?.includes("no-new-privileges")||(h.SecurityOpt?.some(x=>x!=="no-new-privileges"))||
  Object.keys(h.PortBindings??{}).length||n.ExposedPorts&&Object.keys(n.ExposedPorts).length||
  h.PublishAllPorts||h.PidMode||h.IpcMode!=="private"||h.UsernsMode==="host"||h.UTSMode||
  (h.Binds?.length??0)||(c.Mounts??[]).some(m=>m.Type!=="tmpfs"||m.Destination!==tmp)||
  (h.VolumesFrom?.length??0)||(h.Devices?.length??0)||(h.DeviceRequests?.length??0)||
  (h.ExtraHosts?.length??0)||(h.Dns?.length??0)||n.Env?.some(v=>/^(all|http|https|ftp)_proxy=.+/i.test(v))||
  Object.keys(h.Tmpfs??{}).join()!==tmp||h.Tmpfs[tmp]!=="rw,noexec,nosuid,nodev,size=96m,mode=1777"||h.Memory!==limits.ram||h.MemorySwap!==limits.ram||
  h.ShmSize!==limits.shm||h.PidsLimit!==limits.pids;
 if(bad)throw Error("unexpected sandbox declaration; guest was not started");
 return true;
}
const run=args=>execFileSync("docker",["--context","orbstack",...args],{encoding:"utf8",timeout:35000,maxBuffer:262144,stdio:["ignore","pipe","pipe"]});
export function createArgs(nonce,source,card){
 return ["create","--pull=never","--platform=linux/arm64","--name","mp-owned-"+nonce,"--label","org.movieparty.owned-reference="+nonce,"--network=none","--ipc=private","--read-only","--user=1001:1001","--cap-drop=ALL","--security-opt=no-new-privileges","--pids-limit=150","--memory=1g","--memory-swap=1g","--shm-size=256m","--tmpfs","/tmp:rw,noexec,nosuid,nodev,size=96m,mode=1777","--env","HOME=/tmp","--env","XDG_CONFIG_HOME=/tmp","--env","XDG_CACHE_HOME=/tmp","--env","HTTP_PROXY=","--env","HTTPS_PROXY=","--env","ALL_PROXY=","--env","http_proxy=","--env","https_proxy=","--env","all_proxy=","--entrypoint=/usr/bin/node",image,"-e",source,JSON.stringify(card)]
}
export async function main(){
 const cached=JSON.parse(run(["image","inspect",image]))[0];if(cached.Id!==id||cached.Architecture!=="arm64"||cached.Os!=="linux")throw Error("reviewed arm64 image unavailable; nothing started");
 const nonce=randomUUID(),source=readFileSync(new URL("./guest.cjs",import.meta.url),"utf8");
 return withOwnedBroker(async(read,hits)=>{const card=await read("owned-card-v1");const container=run(createArgs(nonce,source,card)).trim();
 if(!/^[a-f0-9]{64}$/.test(container))throw Error("container identity missing");
 try{const c=JSON.parse(run(["inspect",container]))[0];checked(c,nonce);if(c.Id!==container||c.State.Running||c.Config.Cmd[1]!==source||c.Config.Cmd[2]!==JSON.stringify(card))throw Error("unexpected container identity");
 const out=run(["start","-a",container]);const end=JSON.parse(run(["inspect",container]))[0];const r=JSON.parse(out.trim());
 if(end.State.ExitCode!==0||r?.schema!==1||r.rendered!==true||r.browserEngine!=="Chromium"||r.interfaces?.join()!=="lo"||r.uid!==1001||hits()!==1)throw Error("missing owned render receipt");
 console.log(JSON.stringify({image,interfaces:r.interfaces,rendered:true,fixtureBrokerRequests:hits(),realSitesEnabled:false}));
 }finally{const c=JSON.parse(run(["inspect",container]))[0];if(c.Id===container&&c.Config.Labels?.["org.movieparty.owned-reference"]===nonce)run(["rm","-f",container]);}
 });
}
if(process.argv[1]&&import.meta.url===pathToFileURL(process.argv[1]).href){if(process.argv.length!==3||process.argv[2]!=="--owned-offline")throw Error("use --owned-offline");main().catch(()=>{console.error("Owned browser helper not verified. No download or provider route is enabled.");process.exitCode=1})}
