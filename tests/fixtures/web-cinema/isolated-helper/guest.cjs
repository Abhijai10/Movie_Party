// Runs only inside the disposable no-NIC guest. No untrusted URL, browser
// profile, network broker, host mount, display server or CDP network listener.
async function main(){
 const fs=await import("node:fs"), {spawn}=await import("node:child_process");
 const input=JSON.parse(process.argv[1]);
 if(!input||input.name!=="Movie Party reference"||input.color!=="#452e73"||input.durationMs!==1200)throw Error("unexpected input");
 const status=fs.readFileSync("/proc/self/status","utf8"), mounts=fs.readFileSync("/proc/self/mountinfo","utf8");
 if(!/^NoNewPrivs:\s*1$/m.test(status)||!/^CapEff:\s*0+$/m.test(status)||!mounts.split("\n").some(l=>{const a=l.split(" ");return a[4]==="/"&&a[5].split(",").includes("ro")})) throw Error("guest policy missing");
 const interfaces=fs.readdirSync("/sys/class/net").sort();
 if(interfaces.join()!=="lo"||process.getuid()===0)throw Error("guest boundary unavailable");
 const html="<meta http-equiv='Content-Security-Policy' content=\"default-src 'none'; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'\"><body style='background:"+input.color+"'><h1>"+input.name+"</h1><output id='duration'>"+input.durationMs+"</output>";
 const bin=/*OWNED_BROWSER_EXECUTABLE*/ null;
 if(!bin)throw Error("use reviewed owned guest profile");
 const b=spawn(bin,["--headless","--disable-gpu","--disable-background-networking","--no-first-run","--no-default-browser-check","--user-data-dir=/tmp/movie-party-guest","--remote-debugging-pipe","about:blank"],{stdio:["ignore","ignore","ignore","pipe","pipe"]});
 const pending=new Map();let serial=0,carry="",bytes=0;
 const fail=err=>{for(const {reject} of pending.values())reject(err);pending.clear()};
 b.on("exit",()=>fail(Error("browser exited before receipt")));b.on("error",fail);
 b.stdio[4].setEncoding("utf8");b.stdio[4].on("data",data=>{bytes+=Buffer.byteLength(data);if(bytes>2**20){b.kill();return}
   carry+=data;let n;while((n=carry.indexOf("\0"))>=0){let m=JSON.parse(carry.slice(0,n));carry=carry.slice(n+1);
   if(pending.has(m.id)){const {resolve,reject}=pending.get(m.id);pending.delete(m.id);if(m.error)reject(Error("browser command refused"));else resolve(m.result)}}});
 const send=(method,params={},sessionId)=>new Promise((resolve,reject)=>{const id=++serial;pending.set(id,{resolve,reject});b.stdio[3].write(JSON.stringify({id,method,params,sessionId})+"\0")});
 const timer=setTimeout(()=>{fail(Error("browser deadline"));b.kill()},20000);
 try{const {targetId}=await send("Target.createTarget",{url:"about:blank"});
 const {sessionId:s}=await send("Target.attachToTarget",{targetId,flatten:true});
 const local="data:text/html;base64,"+Buffer.from(html).toString("base64");
 const nav=await send("Page.navigate",{url:local},s);if(nav.errorText)throw Error("fixture failed to render");
 let got;
 for(let i=0;i<60;i++){got=(await send("Runtime.evaluate",{expression:'({title:document.querySelector("h1")?.textContent, duration:document.querySelector("output")?.textContent,bg:getComputedStyle(document.body).backgroundColor, width:document.querySelector("h1")?.getBoundingClientRect().width})',returnByValue:true},s)).result.value;
 if(got?.title===input.name&&got?.duration==="1200"&&got?.bg==="rgb(69, 46, 115)"&&got.width>0)break;got=null;await new Promise(r=>setTimeout(r,50));}
 if(!got)throw Error("fixture not rendered");
 const v=await send("Browser.getVersion"), product=v?.product;
 if(!/^(?:HeadlessChrome|Chrome)\/\d+(?:\.\d+){3}$/.test(product??""))throw Error("browser version missing");
 const expected=fs.statSync(bin), running=fs.statSync("/proc/"+b.pid+"/exe");
 if(!expected.isFile()||running.dev!==expected.dev||running.ino!==expected.ino)throw Error("unexpected guest process executable");
 console.log(JSON.stringify({schema:2,browserEngine:"Chromium",product,executable:bin,rendered:true,interfaces,uid:process.getuid()}));
 }finally{clearTimeout(timer);b.kill()}
}
main().catch(e=>{console.error(e.message);process.exitCode=1});
