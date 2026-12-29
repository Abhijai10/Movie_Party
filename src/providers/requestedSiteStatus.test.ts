import { describe, expect, it } from "vitest";
import { requestedSiteCopy, requestedSiteRows } from "./requestedSiteStatus";
describe("requested website disposition", () => {
  const row = {homepage:"https://classroom.example.org",route:"unverifiedOrigin",contacted:false,inCinemaEnabled:false};
  it("displays exactly the native static disposition without treating registration as a capability", () => {
    expect(requestedSiteRows([row])).toEqual([row]);
    expect(requestedSiteCopy.unverifiedOrigin.detail).toContain("grants no access");
    expect(requestedSiteCopy.officialVideoLinkRequired.detail).toContain("exact link");
    expect(requestedSiteCopy.manualWebsiteOnly.detail).toContain("no automatic sign-in or synchronization");
    for (const bad of [[{...row,contacted:true}],[{...row,inCinemaEnabled:true}],[{...row,route:"playbackReady"}],[{...row,homepage:"https://classroom.example.org/private?token=x"}],[row,row]])
      expect(()=>requestedSiteRows(bad)).toThrow(/Invalid local website/);
  });
});
