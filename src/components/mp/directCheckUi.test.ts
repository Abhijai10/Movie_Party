import { describe, expect, it, vi } from "vitest";
import { BackendCommandError, type AppSnapshot } from "../../backend/appRuntime";
import { createDirectCheckUi, emptyDirectCheckView, type DirectCheckOwner } from "./directCheckUi";

const snapshot = (revision:number) => ({ revision }) as AppSnapshot;
const owner = (sessionGeneration:number, mediaId:string|null="direct-owned") : DirectCheckOwner => ({sessionGeneration,mediaId});
function deferred<T>() {
  let resolve!: (value:T)=>void, reject!: (reason:unknown)=>void;
  const promise=new Promise<T>((yes,no)=>{resolve=yes;reject=no;});
  return {promise,resolve,reject};
}
const superseded = () => new BackendCommandError("supply_direct_video","MP-DIRECT-012 Paste a new link for this room or wait for the current check to finish.");
const checkFailure = () => new BackendCommandError("supply_direct_video","MP-DIRECT-009 This device could not fetch the video.");
const cancelFailure = () => new BackendCommandError("cancel_direct_check","MP-DIRECT-012 Cancellation is no longer current.");
function setup(a=owner(7)) {
  let state=emptyDirectCheckView(null);
  const applied:number[]=[];
  const ui=createDirectCheckUi({publish:next=>{state=next;},apply:next=>{applied.push(next.revision);}});
  ui.activate(a);
  return {ui,a,applied,state:()=>state};
}

describe("direct link owned cancellation race contracts",()=>{
  it("confirmed cancellation retires the exact pending request before its late superseded error",async()=>{
    const {ui,a,state,applied}=setup(),pending=deferred<AppSnapshot>(),cancel=deferred<AppSnapshot>();
    const check=ui.check(a,()=>pending.promise);ui.observe(a,"check-1");
    const c=ui.cancel(a,"check-1",()=>cancel.promise);
    cancel.resolve(snapshot(11));await c;
    expect(state().checking).toBe(false);
    expect(state().cancelling).toBe(false);
    pending.reject(superseded());await check;
    expect(state().error).toBe("");
    expect(applied).toEqual([11]);
  });
  it("a superseded result while exact cancellation is in flight does not flash a stale error",async()=>{
    const {ui,a,state}=setup(),p=deferred<AppSnapshot>(),c=deferred<AppSnapshot>();
    const work=ui.check(a,()=>p.promise);ui.observe(a,"check-1");
    const cancel=ui.cancel(a,"check-1",()=>c.promise);
    p.reject(superseded());await work;
    expect(state().error).toBe("");
    expect(state().cancelling).toBe(true);
    c.resolve(snapshot(1));await cancel;
    expect(state().cancelling).toBe(false);
    expect(state().checking).toBe(false);
    expect(state().error).toBe("");
  });
  it("keeps actual cancel failure and a still-current genuine check error visible",async()=>{
    const {ui,a,state}=setup(),p=deferred<AppSnapshot>(),c=deferred<AppSnapshot>();
    const work=ui.check(a,()=>p.promise);ui.observe(a,"check-1");
    const cancel=ui.cancel(a,"check-1",()=>c.promise);
    c.reject(cancelFailure());await cancel;
    expect(state().checking).toBe(true);
    expect(state().error).toContain("Cancellation is no longer current");
    p.reject(checkFailure());await work;
    expect(state().checking).toBe(false);
    expect(state().error).toContain("could not fetch");
  });
  it("reports genuine failed cancellation after a deferred retired-check message",async()=>{
    const {ui,a,state}=setup(),p=deferred<AppSnapshot>(),c=deferred<AppSnapshot>();
    const work=ui.check(a,()=>p.promise);ui.observe(a,"check-1");
    const cancel=ui.cancel(a,"check-1",()=>c.promise);
    p.reject(superseded());await work;
    expect(state().error).toBe("");
    c.reject(cancelFailure());await cancel;
    expect(state().error).toContain("Cancellation is no longer current");
    expect(state().checking).toBe(false);
  });
  it("never applies a stale old A request/error on A→B→A scope identity",async()=>{
    const {ui,a,state,applied}=setup(),old=deferred<AppSnapshot>(),next=deferred<AppSnapshot>();
    const first=ui.check(a,()=>old.promise);ui.observe(a,"check-A");
    ui.deactivate(a);const b=owner(8,"direct-b");ui.activate(b);ui.deactivate(b);
    const aAgain=owner(7);ui.activate(aAgain);
    const current=ui.check(aAgain,()=>next.promise);ui.observe(aAgain,"check-new");
    next.reject(checkFailure());await current;
    expect(state().error).toContain("could not fetch");
    old.resolve(snapshot(99));await first;
    expect(state().error).toContain("could not fetch");
    expect(applied).toEqual([]);
  });
  it("does not send cancellation for an outdated check ID or retired owner",async()=>{
    const {ui,a,applied}=setup(),p=deferred<AppSnapshot>();
    const first=ui.check(a,()=>p.promise);ui.observe(a,"new-id");
    const forbidden=vi.fn(()=>Promise.resolve(snapshot(99)));
    await ui.cancel(a,"old-id",forbidden);
    expect(forbidden).not.toHaveBeenCalled();
    ui.deactivate(a);ui.activate(owner(8));
    await ui.cancel(a,"new-id",forbidden);
    expect(forbidden).not.toHaveBeenCalled();
    p.reject(superseded());await first;
    expect(applied).toEqual([]);
  });
  it("retires both old operations on a replacement native check ID and ignores their late settlements",async()=>{
    const {ui,a,state,applied}=setup(),p=deferred<AppSnapshot>(),c=deferred<AppSnapshot>();
    const work=ui.check(a,()=>p.promise);ui.observe(a,"check-old");
    const cancel=ui.cancel(a,"check-old",()=>c.promise);
    ui.observe(a,"check-new");
    expect(state()).toMatchObject({checking:false,cancelling:false,error:""});
    const forbidden=vi.fn(()=>Promise.resolve(snapshot(99)));
    await ui.cancel(a,"check-old",forbidden);
    await ui.check(a,forbidden);
    expect(forbidden).not.toHaveBeenCalled();
    p.resolve(snapshot(1));c.reject(cancelFailure());await Promise.all([work,cancel]);
    expect(applied).toEqual([]);
    expect(state().error).toBe("");
    await ui.cancel(a,"check-new",()=>Promise.resolve(snapshot(2)));
    expect(applied).toEqual([2]);
  });
  it("allows only one current local check and one exact cancellation at a time",async()=>{
    const {ui,a,state}=setup(),p=deferred<AppSnapshot>(),c=deferred<AppSnapshot>();
    const work=ui.check(a,()=>p.promise);
    const forbidden=vi.fn(()=>Promise.resolve(snapshot(99)));
    await ui.check(a,forbidden);
    ui.observe(a,"check-one");
    const cancel=ui.cancel(a,"check-one",()=>c.promise);
    await ui.cancel(a,"check-one",forbidden);
    await ui.check(a,forbidden);
    expect(forbidden).not.toHaveBeenCalled();
    c.resolve(snapshot(3));await cancel;
    expect(state()).toMatchObject({checking:false,cancelling:false,error:""});
    p.resolve(snapshot(4));await work;
  });
  it("does not suppress a genuine current check failure during cancellation",async()=>{
    const {ui,a,state}=setup(),p=deferred<AppSnapshot>(),c=deferred<AppSnapshot>();
    const work=ui.check(a,()=>p.promise);ui.observe(a,"check-one");
    const cancel=ui.cancel(a,"check-one",()=>c.promise);
    p.reject(checkFailure());await work;
    expect(state().error).toContain("could not fetch");
    expect(state().cancelling).toBe(true);
    c.resolve(snapshot(3));await cancel;
    expect(state().error).toContain("could not fetch");
    expect(state().cancelling).toBe(false);
  });
  it("current success applies once and a current genuine later error is shown",async()=>{
    const {ui,a,state,applied}=setup();
    await ui.check(a,()=>Promise.resolve(snapshot(42)));
    expect(applied).toEqual([42]);
    expect(state().checking).toBe(false);
    await ui.check(a,()=>Promise.reject(checkFailure()));
    expect(state().error).toContain("could not fetch");
  });
  it("can cancel a current native check even when the local form did not start it",async()=>{
    const {ui,a,state,applied}=setup();
    ui.observe(a,"external-current");
    await ui.cancel(a,"external-current",()=>Promise.resolve(snapshot(5)));
    expect(applied).toEqual([5]);
    expect(state().checking).toBe(false);
    expect(state().error).toBe("");
  });
});
