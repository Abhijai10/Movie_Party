import { wideEyebrowClass, fieldIntroClass } from "../components/mp/classTokens";
import { useEffect, useState } from "react";
import { m } from "framer-motion";
import { Check, CircleDashed, X } from "lucide-react";
import { CinemaButton } from "../components/mp/CinemaButton";
import { SilkBackground } from "../components/mp/SilkBackground";
import { getPrerequisiteStatuses } from "../backend/appRuntime";
import type { PrerequisiteStatus } from "../backend/appRuntime";

export type { PrerequisiteStatus };

/**
 * UI_UX_SPEC §10 + §11 — First Run welcome + prerequisite checks.
 *
 * Truth rules (§38 + §11):
 * - every row shows the REAL detected state — "Not requested" for
 *   permissions we have not asked for yet. NEVER a green check for an
 *   unverified thing, and NEVER a premature permission prompt (the §11
 *   rule: do not request camera/screen before necessary unless the
 *   onboarding explains why);
 * - missing prerequisites are surfaced honestly with what breaks without
 *   them — no silent fallback (§29);
 * - Continue is always available: nothing here blocks entering the app
 *   (Netflix sync needs Chrome; local playback needs libmpv; the missing
 *   piece disables exactly its own capability).
 */
type FirstRunViewProps = {
  onContinue: () => void;
  inviteNotice?: string | null;
};

function stateIcon(state: PrerequisiteStatus["state"]) {
  if (state === "OK") {
    return <Check className="w-4 h-4 mp-text-success" strokeWidth={2.2} />;
  }
  if (state === "MISSING") {
    return <X className="w-4 h-4 mp-text-danger" strokeWidth={2.2} />;
  }
  if (state === "NOT_REQUESTED") {
    return <CircleDashed className="w-4 h-4 mp-text-muted" strokeWidth={1.6} />;
  }
  return <CircleDashed className="w-4 h-4 mp-text-info" strokeWidth={1.6} />;
}

export function stateLabelFor(state: PrerequisiteStatus["state"]): string {
  switch (state) {
    case "OK":
      return "Ready";
    case "MISSING":
      return "Not found";
    case "NOT_REQUESTED":
      return "Not requested";
    case "OPTIONAL":
      return "Optional";
  }
}

export function FirstRunView({ onContinue, inviteNotice }: FirstRunViewProps) {
  const [checks, setChecks] = useState<PrerequisiteStatus[] | null>(null);

  useEffect(() => {
    let cancelled = false;
    void getPrerequisiteStatuses().then((statuses) => {
      if (!cancelled) {
        setChecks(statuses);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  return (
    <div className="mp-screen-scroll" data-testid="first-run">
      <SilkBackground />
      <main className="tailscale-layout">
        <m.section
          initial={{ opacity: 0, y: 18 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.7, ease: [0.22, 1, 0.36, 1] }}
          className="first-run-main"
        >
          <span className={wideEyebrowClass}>
            Welcome to Movie Party
          </span>
          <h1 className="font-serif-display mp-text-fg text-[52px] leading-[0.98] tracking-[-0.02em] mt-4">
            Watch together.
            <br />
            <span className="italic mp-text-fg">Stay synchronized.</span>
          </h1>

          <div className="mt-12">
            <h2 className={fieldIntroClass}>
              Setup
            </h2>
            {checks === null ? (
              <p className="text-sm mp-text-muted" data-testid="first-run-checks-loading">
                Checking this Mac…
              </p>
            ) : (
              <ul className="space-y-3" data-testid="first-run-checks">
                {checks.map((check) => (
                  <li
                    key={check.id}
                    className="flex items-start justify-between gap-6"
                    data-testid={`prereq-${check.id}`}
                  >
                    <span className="flex items-baseline gap-3 min-w-0">
                      <span className="flex items-center gap-2.5 text-sm mp-text-fg">
                        {stateIcon(check.state)}
                        {check.label}
                      </span>
                      <span className="text-xs mp-text-muted truncate">{check.detail}</span>
                    </span>
                    <span
                      className={`shrink-0 text-[11px] tracking-[0.14em] uppercase ${
                        check.state === "MISSING"
                          ? "mp-text-danger"
                          : check.state === "OK"
                            ? "mp-text-success"
                            : "mp-text-muted"
                      }`}
                    >
                      {stateLabelFor(check.state)}
                    </span>
                  </li>
                ))}
              </ul>
            )}
          </div>

          {inviteNotice && <p role="status" className="mt-6 text-sm mp-text-fg">{inviteNotice}</p>}
          <div className="mt-12">
            <CinemaButton onClick={onContinue} data-testid="first-run-continue">
              Get Started
            </CinemaButton>
          </div>
        </m.section>
      </main>
    </div>
  );
}
