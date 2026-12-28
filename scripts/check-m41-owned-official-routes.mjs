import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFile, realpath, mkdir, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import path from "node:path";
import {pathToFileURL} from "node:url";
// Uses existing local dependencies and a new owned T7 output. The only
// player signals below are synthetic; actual product-page controls are clicked.
const repo=process.cwd();
const out=process.env.MP_OFFICIAL_ROUTE_OUT;
const browserPkg=process.env.MP_PLAYWRIGHT_MODULE;
const browsers=process.env.PLAYWRIGHT_BROWSERS_PATH;
const t7="/Volumes/T7 Shield/";
assert.equal(await realpath(repo), repo);
assert([repo,out,browserPkg,browsers,process.env.TMPDIR].every(p=>p?.startsWith(t7)));
assert.equal(path.resolve(out),out);
assert.equal(await realpath(path.dirname(out)),path.dirname(out));
await mkdir(out,{mode:0o700});
const fixturePrefix="/src/test-ui/";
const localBuild=path.join(out,"dist");
const {webkit}=await import(pathToFileURL(browserPkg).href);
assert(webkit.executablePath().startsWith(path.resolve(browsers)+"/"));
const {build}=await import(pathToFileURL(path.join(repo,"node_modules/vite/dist/node/index.js")).href);
const input = ["youtube.html","create.html"].map(x=>path.resolve(repo,"src/test-ui",x));
await build({root:repo,configFile:path.resolve(repo,"vite.config.ts"),logLevel:"error",
  build:{outDir:localBuild,emptyOutDir:false,rollupOptions:{input}}});
const mime={".js":"text/javascript",".html":"text/html",".css":"text/css",".woff2":"font/woff2",".svg":"image/svg+xml"};
const srv=createServer(async(req,res)=>{
  try {
    const rel=new URL(req.url,"http://localhost").pathname;
    const file=path.resolve(localBuild,"."+rel);
    assert(file.startsWith(localBuild+"/"));
    const b=await readFile(file);
    res.writeHead(200,{"content-type":mime[path.extname(file)]??"application/octet-stream",
      "content-security-policy":"default-src 'self' 'unsafe-inline' data:; object-src 'none'; frame-src 'self'; connect-src 'self'"});
    res.end(b);
  } catch {res.writeHead(404).end();}
});
await new Promise((ok,err)=>{srv.once("error",err);srv.listen(0,"127.0.0.1",ok)});
const origin="http://127.0.0.1:"+srv.address().port;
let browser;
const results=[];
const sha = b=>createHash("sha256").update(b).digest("hex");
try {
  browser=await webkit.launch({headless:true,timeout:15000});
  for(const [width,height,theme] of [[900,600,"dark"],[1440,900,"light"]]){
    const context=await browser.newContext({viewport:{width,height},serviceWorkers:"block",reducedMotion:"reduce"});
    context.setDefaultTimeout(6000);
    const outside=[];
    await context.route("**/*",r=>{
      if(new URL(r.request().url()).origin!==origin){
        outside.push(r.request().url().startsWith("https:")?"HTTPS":"other");
        return r.abort();
      }
      return r.continue();
    });
    const page=await context.newPage();
    const errors=[];
    page.on("pageerror",e=>errors.push(e.message));
    const go=async (s) => {
      const r=await page.goto(origin+fixturePrefix+s,{waitUntil:"load",timeout:12000});
      assert(r?.ok());
      await page.evaluate(t=>{document.documentElement.dataset.theme=t;},theme);
    };
    await go("youtube.html?journey=1");
    const open=page.getByTestId("youtube-open-cinema"), ready=page.getByTestId("youtube-ready-check");
    await open.waitFor();
    assert(await open.isDisabled());
    assert.equal(await ready.count(),0);
    // Only the fixture injects a player-side observation. Navigation below is real UI.
    await page.getByTestId("simulate-player-unavailable").evaluate((ownedFixtureControl)=>ownedFixtureControl.click());
    await page.getByRole("alert").filter({hasText:"The owner does not allow embedded playback."}).waitFor();
    assert(await open.isDisabled());
    assert.equal(await ready.count(),0);
    await page.getByTestId("simulate-player-confirmed").evaluate((ownedFixtureControl)=>ownedFixtureControl.click());
    await ready.waitFor();
    assert.equal(await open.isDisabled(),false);
    await open.click();
    await page.locator(".youtube-stage .youtube-player-slot").waitFor();
    assert(await page.locator(".youtube-stage .youtube-player-slot").evaluate(e=>{const b=e.getBoundingClientRect();return b.width>=220&&b.height>=150}));
    assert(!(await page.locator(".youtube-hidden-frame.movie-frame").isVisible()));
    assert.equal(await page.getByTestId("youtube-open-cinema").count(),0);
    const shot=await page.screenshot();
    await writeFile(path.join(out,"owned-route-cinema-"+theme+".png"),shot,{flag:"wx"});
    results.push({theme,viewport:[width,height],previewDenialThenConfirmedOpenCinema:true,cinemaSha256:sha(shot)});
    await go("youtube.html?journey=1");
    await page.getByTestId("simulate-player-confirmed").evaluate((ownedFixtureControl)=>ownedFixtureControl.click());
    await page.getByTestId("youtube-ready-check").click();
    await page.getByTestId("ready-back-btn").waitFor();
    results.push({theme,confirmedReadyJourney:true});
    for(const [url,hint,choice] of [
      ["https://media.example/movie.mp4?token=synthetic",/Native video candidate/i,"link"],
      ["https://media.example/clear.m3u8",/Clear HLS candidate/i,"link"],
      ["https://www.youtube.com/watch?v=abcdefghijk",/Official YouTube/i,"youtube"],
      ["https://vimeo.com/123456",/webpage|no approved/i,"manualWebsite"],
      ["https://media.example/clear.mpd",/DASH/i,null],
    ]){
      console.log("OWNED_CAPTURE_CASE",theme,new URL(url).hostname,choice);
      await go("create.html?direct=1");
      await page.getByTestId("link-url-input").fill(url);
      const status=page.getByTestId("paste-link-route");
      await page.waitForFunction(({source,flags})=>new RegExp(source,flags).test(document.querySelector('[data-testid="paste-link-route"]')?.textContent??""),{source:hint.source,flags:hint.flags});
      assert.match(await status.textContent(),hint);
      const action=page.getByTestId("prepare-cinema-btn");
      if(choice===null) assert(await action.isDisabled());
      else {
        const selected=choice==="manualWebsite" ? page.getByRole("button",{name:"Website room (manual playback)"}) : action;
        await selected.click();
        await page.waitForFunction(expect=>document.querySelector('[data-testid="fixture-note"]')?.textContent===expect,"create:"+choice);
      }
      results.push({theme,input:new URL(url).hostname,choice});
    }
    assert.deepEqual(outside,[]);
    assert.deepEqual(errors,[]);
    await context.close();
  }
  const record={result:"PASS",webkit:browser.version(),cases:results.length,results,providerNavigations:0,providerAccounts:0,actualPlaybackClaim:false,realAppChanged:false,freshMinifiedFixture:true};
  await writeFile(path.join(out,"receipt.json"),JSON.stringify(record,null,2)+"\n",{flag:"wx"});
  console.log(JSON.stringify(record));
} finally {
  await browser?.close();
  srv.closeAllConnections();
  await new Promise(ok=>srv.close(ok));
}
