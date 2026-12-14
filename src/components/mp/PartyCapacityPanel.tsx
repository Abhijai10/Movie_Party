import { Gauge, Loader2 } from "lucide-react";
import { useState, type SyntheticEvent } from "react";
import type { PartyCapacity } from "../../backend/appRuntime";

type PartyCapacityPanelProps = {
  capacity?: PartyCapacity | null;
  isHost: boolean;
  /** Host-only: apply an explicit uplink in bits per second, or null to fall
   *  back to the measured-or-conservative figure. */
  onSetUplink?: (bitsPerSecond: number | null) => void | Promise<void>;
  error?: string | null;
  testId?: string;
};

function formatMbps(bitsPerSecond: number): string {
  const mbps = bitsPerSecond / 1_000_000;
  return mbps >= 10 ? `${mbps.toFixed(0)} Mbps` : `${mbps.toFixed(1)} Mbps`;
}

/** Where the advertised uplink came from, in words that never over-claim. */
export function provenanceLine(capacity: PartyCapacity): string {
  switch (capacity.source) {
    case "measured": {
      const age = capacity.measuredAgeMs;
      const ageNote =
        age === null || age === undefined
          ? ""
          : age < 60_000
            ? " (moments ago)"
            : ` (${Math.round(age / 60_000)} min ago)`;
      return `Measured from this party's own media transfer · ${formatMbps(capacity.uplinkBps)} up${ageNote}`;
    }
    case "hostConfigured":
      return `Your uplink setting · ${formatMbps(capacity.uplinkBps)} up`;
    default:
      return `Safe default until a real transfer is measured · ${formatMbps(capacity.uplinkBps)} up`;
  }
}

export function limitingLine(capacity: PartyCapacity): string {
  if (capacity.guests >= capacity.seatCeiling) {
    return `Movie Party caps a private party at ${String(capacity.seatCeiling)} guests, not your connection.`;
  }
  return `Your uplink is the limit: each guest needs ${formatMbps(capacity.perGuestBps)} plus audio and control.`;
}

export function PartyCapacityPanel({
  capacity,
  isHost,
  onSetUplink,
  error = null,
  testId = "party-capacity",
}: PartyCapacityPanelProps) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [localError, setLocalError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  if (!capacity) {
    return null;
  }

  const submit = (event: SyntheticEvent<HTMLFormElement>) => {
    event.preventDefault();
    setLocalError(null);
    const mbps = Number(draft.replace(",", "."));
    if (!Number.isFinite(mbps) || mbps < 1 || mbps > 2_000) {
      setLocalError("Enter an uplink between 1 and 2000 Mbps.");
      return;
    }
    setSaving(true);
    void Promise.resolve(onSetUplink?.(Math.round(mbps * 1_000_000)))
      .then(() => {
        setEditing(false);
        setDraft("");
      })
      .catch(() => {
        setLocalError("That setting did not save. Check the connection and try again.");
      })
      .finally(() => {
        setSaving(false);
      });
  };

  return (
    <section
      className="rounded-2xl border border-white/10 bg-white/[0.02] p-4"
      data-testid={testId}
      aria-label="Party capacity"
    >
      <div className="flex items-start justify-between gap-4">
        <div className="flex items-start gap-3">
          <Gauge className="mt-0.5 h-4 w-4 shrink-0 text-[#C4A7FF]" strokeWidth={1.6} />
          <div>
            <p className="text-[11px] uppercase tracking-[0.26em] text-white/50">
              {isHost ? "This room can carry" : "Room capacity"}
            </p>
            <p
              className="mt-1 font-serif-display text-2xl text-white"
              data-testid="capacity-guests"
            >
              {capacity.guests} guest{capacity.guests === 1 ? "" : "s"}
            </p>
          </div>
        </div>
        {isHost && onSetUplink ? (
          <button
            type="button"
            onClick={() => {
              setEditing((current) => !current);
              setLocalError(null);
            }}
            className="min-h-[44px] rounded-full border border-white/15 px-3 text-[10px] uppercase tracking-[0.18em] text-white/60 transition hover:border-white/30 hover:text-white focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#C4A7FF]"
            aria-expanded={editing}
            data-testid="capacity-edit-btn"
          >
            {editing ? "Close" : "Set uplink"}
          </button>
        ) : null}
      </div>

      <p className="mt-3 text-xs leading-relaxed text-white/65" data-testid="capacity-source">
        {provenanceLine(capacity)}
      </p>
      <p className="mt-1 text-[11px] leading-relaxed text-white/40" data-testid="capacity-limiting">
        {limitingLine(capacity)}
      </p>

      {isHost && editing ? (
        <form onSubmit={submit} className="mt-4 flex flex-wrap items-end gap-2">
          <label className="flex-1">
            <span className="block text-[10px] uppercase tracking-[0.2em] text-white/45">
              Your upload speed (Mbps)
            </span>
            <input
              type="number"
              inputMode="decimal"
              min={1}
              max={2000}
              step={1}
              value={draft}
              onChange={(event) => {
                setDraft(event.target.value);
              }}
              placeholder={capacity.source === "hostConfigured" ? undefined : "e.g. 25"}
              className="mt-1 w-full min-h-[44px] rounded-xl border border-white/15 bg-black/30 px-3 text-sm text-white placeholder:text-white/30 focus:border-[#C4A7FF]/60 focus:outline-none"
              aria-invalid={localError != null}
              aria-describedby={localError ? `${testId}-error` : undefined}
              data-testid="capacity-uplink-input"
            />
          </label>
          <button
            type="submit"
            disabled={saving || draft.trim().length === 0}
            className="min-h-[44px] rounded-full bg-[#6B46C1] px-4 text-[10px] uppercase tracking-[0.18em] text-white transition hover:bg-[#7C57D6] disabled:cursor-not-allowed disabled:opacity-50"
            data-testid="capacity-save-btn"
          >
            {saving ? <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" /> : "Save"}
          </button>
          <button
            type="button"
            onClick={() => {
              setLocalError(null);
              setSaving(true);
              void Promise.resolve(onSetUplink?.(null))
                .then(() => {
                  setEditing(false);
                  setDraft("");
                })
                .finally(() => {
                  setSaving(false);
                });
            }}
            className="min-h-[44px] rounded-full border border-white/15 px-4 text-[10px] uppercase tracking-[0.18em] text-white/60 transition hover:border-white/30 hover:text-white"
            data-testid="capacity-default-btn"
          >
            Use default
          </button>
        </form>
      ) : null}

      {(localError ?? error) ? (
        <p
          role="alert"
          id={`${testId}-error`}
          className="mt-2 text-xs text-[#FCA5A5]"
          data-testid="capacity-error"
        >
          {localError ?? error}
        </p>
      ) : null}
    </section>
  );
}
