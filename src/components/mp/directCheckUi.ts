import { BackendCommandError, commandErrorMessage, type AppSnapshot } from "../../backend/appRuntime";

export type DirectCheckOwner = { sessionGeneration: number; mediaId: string | null };
export type DirectCheckView = { owner: DirectCheckOwner | null; checking: boolean; cancelling: boolean; error: string };
type Sink = { apply: (snapshot: AppSnapshot) => void; publish: (view: DirectCheckView) => void };
type Check = { owner: DirectCheckOwner; checkId?: string; supersededWhileCancelling: boolean };
type Cancel = { owner: DirectCheckOwner; checkId: string; target: Check | null };
export const emptyDirectCheckView = (owner: DirectCheckOwner | null): DirectCheckView => ({
  owner, checking: false, cancelling: false, error: "",
});

/** Bind local async work to the exact form incarnation and observed native operation. */
export function createDirectCheckUi(sink: Sink) {
  let view = emptyDirectCheckView(null);
  let owner: DirectCheckOwner | null = null;
  let nativeCheckId: string | undefined;
  let activeCheck: Check | null = null;
  let activeCancel: Cancel | null = null;
  const update = (next: Partial<DirectCheckView>) => { view = { ...view, ...next }; sink.publish(view); };
  const ownsCheck = (op: Check) => owner === op.owner && activeCheck === op;
  const ownsCancel = (op: Cancel) => owner === op.owner && activeCancel === op;
  const cancellationTargets = (op: Check) => activeCancel?.target === op;
  const isRetiredCheckError = (reason: unknown) =>
    reason instanceof BackendCommandError && reason.command === "supply_direct_video" && reason.code === "MP-DIRECT-012";

  return {
    activate(next: DirectCheckOwner) {
      owner = next;
      activeCheck = null;
      activeCancel = null;
      nativeCheckId = undefined;
      view = emptyDirectCheckView(next);
      sink.publish(view);
    },
    deactivate(previous: DirectCheckOwner) {
      if (owner !== previous) return;
      owner = null;
      activeCheck = null;
      activeCancel = null;
      nativeCheckId = undefined;
      view = emptyDirectCheckView(null);
    },
    observe(current: DirectCheckOwner, checkId: string | undefined) {
      if (owner !== current) return;
      nativeCheckId = checkId;
      let retireCheck = false, retireCancel = false;
      if (activeCheck && checkId) {
        if (activeCheck.checkId === undefined) activeCheck.checkId = checkId;
        else if (activeCheck.checkId !== checkId) { activeCheck = null; retireCheck = true; }
      }
      if (activeCancel && checkId && activeCancel.checkId !== checkId) {
        activeCancel = null;
        retireCancel = true;
      }
      if (retireCheck || retireCancel) update({
        checking: retireCheck ? false : view.checking,
        cancelling: retireCancel ? false : view.cancelling,
        error: "",
      });
    },
    async check(current: DirectCheckOwner, work: () => Promise<AppSnapshot>) {
      if (owner !== current || activeCheck || activeCancel || nativeCheckId !== undefined) return;
      const op: Check = { owner: current, supersededWhileCancelling: false };
      activeCheck = op;
      update({ checking: true, error: "" });
      try {
        const next = await work();
        if (!ownsCheck(op)) return;
        sink.apply(next);
        if (!ownsCheck(op)) return;
        activeCheck = null;
        update({ checking: false });
      } catch (reason) {
        if (!ownsCheck(op)) return;
        // Cancellation may invalidate the native command before its own result arrives.
        // Only defer the exact expected supersession; real failures remain visible.
        if (cancellationTargets(op) && isRetiredCheckError(reason)) {
          op.supersededWhileCancelling = true;
          update({ checking: false });
          return;
        }
        activeCheck = null;
        update({ checking: false, error: commandErrorMessage(reason, "Link check failed.") });
      }
    },
    async cancel(current: DirectCheckOwner, checkId: string, work: () => Promise<AppSnapshot>) {
      if (owner !== current || activeCancel || nativeCheckId !== checkId) return;
      const op: Cancel = { owner: current, checkId, target: activeCheck?.checkId === checkId ? activeCheck : null };
      activeCancel = op;
      update({ cancelling: true, error: "" });
      try {
        const next = await work();
        if (!ownsCancel(op)) return;
        // The confirmed cancellation retires only its own request, never a newer one.
        if (op.target && activeCheck === op.target) activeCheck = null;
        if (nativeCheckId === op.checkId) nativeCheckId = undefined;
        sink.apply(next);
        if (!ownsCancel(op)) return;
        activeCancel = null;
        update({ checking: activeCheck !== null && !activeCheck.supersededWhileCancelling, cancelling: false });
      } catch (reason) {
        if (!ownsCancel(op)) return;
        if (op.target?.supersededWhileCancelling && activeCheck === op.target) activeCheck = null;
        activeCancel = null;
        update({ checking: activeCheck !== null, cancelling: false, error: commandErrorMessage(reason, "Cancellation failed.") });
      }
    },
  };
}
