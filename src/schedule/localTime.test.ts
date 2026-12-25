import { describe, expect, it } from "vitest";
import { localTimeChoices } from "./localTime";

describe("real local wall time choices", () => {
  it("refuses non-existent dates and explicit DST spring gaps; separates fold instants",()=>{
    const before=process.env.TZ;
    try{
      process.env.TZ="America/New_York";
      expect(localTimeChoices("2027-02-30","12:00")).toEqual([]);
      expect(localTimeChoices("2027-03-14","02:30")).toEqual([]);
      expect(localTimeChoices("2027-11-07","01:30")).toEqual([Date.parse("2027-11-07T05:30:00Z"),Date.parse("2027-11-07T06:30:00Z")]);
      expect(localTimeChoices("2027-04-17","12:30")).toEqual([Date.parse("2027-04-17T16:30:00Z")]);
      process.env.TZ="Australia/Lord_Howe";
      expect(localTimeChoices("2027-04-04","01:45")).toHaveLength(2);
      const fold=localTimeChoices("2027-04-04","01:45");
      expect((fold[1]??0)-(fold[0]??0)).toBe(30*60_000);
      process.env.TZ="Asia/Kolkata";
      expect(localTimeChoices("2027-11-07","01:30")).toEqual([Date.parse("2027-11-06T20:00:00Z")]);
    } finally { if(before===undefined)delete process.env.TZ;else process.env.TZ=before; }
  });
});
