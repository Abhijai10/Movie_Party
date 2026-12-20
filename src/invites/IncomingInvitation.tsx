import { useCallback, useRef, useState } from "react";
import { Button } from "../components/Button";
import { useDialogFocus } from "../components/useDialogFocus";
import { InviteReviewNotice } from "./nativeInvitePresentation";

type Props = {
  title: string;
  description: string;
  openLabel: string | null;
  onOpen: () => Promise<void>;
  onDismiss: () => Promise<void>;
};

export function IncomingInvitation({ title, description, openLabel, onOpen, onDismiss }: Props) {
  const ref = useRef<HTMLElement>(null);
  const busyRef = useRef(false);
  const dismissRef = useRef(onDismiss);
  dismissRef.current = onDismiss;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = useCallback(async (action: () => Promise<void>) => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (error) {
      setError(error instanceof InviteReviewNotice
        ? error.message
        : "Movie Party could not apply that choice. Try again.");
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }, []);
  const dismiss = useCallback(() => { void run(dismissRef.current); }, [run]);
  useDialogFocus(ref, { onEscape: dismiss });

  return (
    <div
      className="fixed inset-0 z-[71] flex items-center justify-center mp-overlay-bg p-6"
      onKeyDown={(event) => { event.stopPropagation(); }}
    >
      <section
        ref={ref}
        className="modal-panel"
        role="dialog"
        aria-modal="true"
        aria-labelledby="native-invite-title"
      >
        <h1 id="native-invite-title">{title}</h1>
        <div className="modal-body">
          <p>{description}</p>
          {error && <p role="alert">{error}</p>}
        </div>
        <div className="action-row">
          <Button variant="secondary" disabled={busy} onClick={dismiss}>
            {openLabel === null ? "Close" : "Dismiss invitation"}
          </Button>
          {openLabel !== null && (
            <Button variant="primary" disabled={busy} onClick={() => { void run(onOpen); }}>{openLabel}</Button>
          )}
        </div>
      </section>
    </div>
  );
}
