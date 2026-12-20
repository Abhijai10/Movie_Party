import { ArrowLeft, ExternalLink, RefreshCw, UsersRound } from "lucide-react";
import { CinemaButton } from "../components/mp/CinemaButton";
import { SilkBackground } from "../components/mp/SilkBackground";

type PartnerConnectViewProps = {
  isRetrying: boolean;
  onRetry: () => void;
  onOpenHelp: () => void;
  /**
   * Escape hatch (F4). This screen replaces the whole app when a join fails
   * with MP-NET-TS-005, so without a way back the only exit was quitting.
   * Wired to AppShell's canonical goHome path, which clears the stale join
   * error, failure code and pending invite.
   */
  onCancel: () => void;
};

export function PartnerConnectView({
  isRetrying,
  onRetry,
  onOpenHelp,
  onCancel,
}: PartnerConnectViewProps) {
  return (
    <div className="relative min-h-screen overflow-hidden mp-bg-canvas mp-text-fg">
      <SilkBackground variant="dim" />
      <main className="relative z-10 mx-auto flex min-h-screen max-w-5xl items-center px-6 py-12 sm:px-12">
        <section className="grid max-w-2xl gap-7">
          <button
            type="button"
            onClick={onCancel}
            className="flex items-center gap-2 mp-text-secondary hover:mp-text-fg transition text-sm tracking-wider w-fit"
            data-testid="partner-connect-back-btn"
          >
            <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Back
          </button>
          <div className="flex items-center gap-3 mp-text-secondary">
            <span className="flex h-11 w-11 items-center justify-center rounded-full border mp-border-accent mp-bg-accent-wash">
              <UsersRound className="h-5 w-5 mp-text-accent" strokeWidth={1.6} />
            </span>
            <span className="text-[11px] uppercase tracking-[0.28em]">Private connection</span>
          </div>
          <h1 className="font-serif-display text-5xl leading-[0.95] sm:text-6xl">
            Connect to your
            <br />
            <span className="italic">movie partner.</span>
          </h1>
          <p className="max-w-xl text-base leading-relaxed mp-text-secondary">
            Both devices use Tailscale, but this device cannot currently reach the host.
          </p>
          <ul className="grid gap-2 text-sm leading-relaxed mp-text-secondary">
            <li>Make sure the host device is online.</li>
            <li>Make sure both devices are allowed to communicate through Tailscale.</li>
            <li>Share or invite the guest in Tailscale when the devices use separate tailnets.</li>
          </ul>
          <div className="flex flex-wrap items-center gap-3 pt-2">
            <CinemaButton icon={RefreshCw} onClick={onRetry} disabled={isRetrying}>
              Try Again
            </CinemaButton>
            <button
              type="button"
              onClick={onOpenHelp}
              className="inline-flex h-12 items-center gap-2 px-4 text-sm tracking-wide mp-text-secondary transition hover:mp-text-fg"
            >
              <ExternalLink className="h-4 w-4" />
              Setup help
            </button>
            <button
              type="button"
              onClick={onCancel}
              className="inline-flex h-12 items-center gap-2 px-4 text-sm tracking-wide mp-text-secondary transition hover:mp-text-fg"
              data-testid="partner-connect-cancel-btn"
            >
              Cancel and go home
            </button>
          </div>
        </section>
      </main>
    </div>
  );
}
