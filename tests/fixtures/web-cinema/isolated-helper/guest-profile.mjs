// Development/owned-render fixture only. No environment, tag, URL, argument
// or owner-supplied digest can authorize executing a guest image.
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
const marker="/*OWNED_BROWSER_EXECUTABLE*/ null";
const playwright=Object.freeze({
 key:"playwright-1.66-linux-arm64",node:"/usr/bin/node",
 chromium:"/ms-playwright/chromium_headless_shell-1259/chrome-headless-shell-linux-arm64/chrome-headless-shell",
 image:"mcr.microsoft.com/playwright@sha256:c1fb3770019231be1c20b1c336c79af0ab611759a45e30923f9cbaeb50d73d1c",
 id:"sha256:aa1ee4de01ddf60991cff020fa971382154331b99d184a3f05189830f3d4f4b2",
});
const debian=Object.freeze({
 key:"debian-headless-linux-arm64",node:"/usr/local/bin/node",
 chromium:"/usr/lib/chromium/chromium-headless-shell",
 // Immutable Image ID and permitted reference can only be added in a
 // separate source review after the exact owned build/inspection exists.
 image:null,id:null,
});
const profiles=new Map([[playwright.key,playwright],[debian.key,debian]]);
export const defaultProfile=playwright.key;
export const debianProfile=debian.key;
const recipe=Object.freeze({
 "Dockerfile":"914a2635a551f6447575efac267f84a9dd41d6e19684ddd82601eec0a1d61090",
 "plan.json":"23fd7f47660097e377d64a3544a13cadcbe4a7f9753749620ae6b817f0752035",
 "verify-staged.mjs":"8691797cc21ccd81d69e2a9f6716460a92932baa87a223549be79b3348605c19",
});
function profile(key){const p=profiles.get(key);if(!p)throw Error("unrecognized owned guest profile");return p;}
export function recipeReady(read=name=>readFileSync(new URL("./debian-arm64/"+name,import.meta.url))){
 for(const [name,expected] of Object.entries(recipe)){
  if(createHash("sha256").update(read(name)).digest("hex")!==expected)
    throw Error("owned guest recipe requires new review");
 }
 return true;
}
// This method is deliberately non-executing. It is useful for checking the
// reviewed paths and rendering an owned fixture before a guest image exists.
export function planGuest(key,template){
 const p=profile(key);if(p===debian)recipeReady();
 if(typeof template!=="string"||template.split(marker).length!==2)throw Error("owned guest marker mismatch");
 return Object.freeze({key:p.key,entrypoint:p.node,source:template.replace(marker,JSON.stringify(p.chromium))});
}
export function admittedGuest(key=defaultProfile){
 const p=profile(key);
 if(!p.id||!p.image)throw Error("owned image has no reviewed immutable identity; nothing started");
 return p;
}
