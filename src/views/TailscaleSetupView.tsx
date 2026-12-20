import {
  AlertTriangle,
  Download,
  ExternalLink,
  LogIn,
  Power,
  RefreshCw,
  ShieldCheck,
  Wifi,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { CinemaButton } from "../components/mp/CinemaButton";
import { SilkBackground } from "../components/mp/SilkBackground";
import type {
  TailscaleReadiness,
  TailscaleState,
  TailscaleSetupAction,
} from "../backend/appRuntime";
import { refreshLabelFor } from "../backend/tailscaleOnboarding";

type TailscaleSetupViewProps = {
  readiness: TailscaleReadiness;
  inviteNotice?: string | null;
  isRefreshing: boolean;
  openError: string | null;
  onRefresh: () => void;
  onOpenSetup: (action: TailscaleSetupAction) => void;
};

export type StateContent = {
  eyebrow: string;
  title: string;
  description: string;
  primaryLabel: string;
  primaryAction: TailscaleSetupAction;
  icon: LucideIcon;
  accent: string;
};

export function contentFor(state: TailscaleState): StateContent {
  switch (state) {
    case "NOT_INSTALLED":
      return {
        eyebrow: "Private connection setup",
        title: "Set up your\nprivate connection",
        description:
          "Movie Party needs Tailscale to create a private connection between you and your movie partner. Tailscale isn't installed on this device yet. Install it, sign in, and come back to start your movie night.",
        primaryLabel: "Install Tailscale",
        primaryAction: "INSTALL",
        icon: Download,
        accent: "mp-text-accent mp-border-accent mp-bg-accent-wash",
      };
    case "DAEMON_UNAVAILABLE":
      return {
        eyebrow: "Private connection setup",
        title: "Start Tailscale\non this device",
        description:
          "Tailscale is installed on this device, but it isn't responding right now. Open the Tailscale app to start it, then check again.",
        primaryLabel: "Open Tailscale",
        primaryAction: "OPEN_APP",
        icon: Power,
        accent: "mp-text-warning mp-border-warning mp-bg-warning-wash",
      };
    case "NEEDS_LOGIN":
      return {
        eyebrow: "Private connection setup",
        title: "Sign in to\nTailscale",
        description:
          "Tailscale is installed, but this device isn't signed in to a Tailscale network yet. Open the Tailscale app and sign in to your account, then come back.",
        primaryLabel: "Open Tailscale",
        primaryAction: "OPEN_APP",
        icon: LogIn,
        accent: "mp-text-accent mp-border-accent mp-bg-accent-wash",
      };
    case "STOPPED":
      return {
        eyebrow: "Private connection setup",
        title: "Turn on\nTailscale",
        description:
          "Tailscale is installed and set up, but the connection is currently off. Open the Tailscale app and turn it on, then check again.",
        primaryLabel: "Open Tailscale",
        primaryAction: "OPEN_APP",
        icon: Wifi,
        accent: "mp-text-warning mp-border-warning mp-bg-warning-wash",
      };
    case "NO_USABLE_ADDRESS":
      return {
        eyebrow: "Private connection setup",
        title: "Connect to your\nprivate network",
        description:
          "Tailscale is running, but this device isn't connected to a private address that Movie Party can use. Open the Tailscale app and make sure it's connected, then check again.",
        primaryLabel: "Open Tailscale",
        primaryAction: "OPEN_APP",
        icon: AlertTriangle,
        accent: "mp-text-danger mp-border-danger mp-bg-danger-wash",
      };
    case "READY":
      throw new Error("READY is not a setup state");
    default:
      return {
        eyebrow: "Private connection setup",
        title: "Check your\nprivate connection",
        description:
          "Movie Party uses Tailscale to securely connect the two devices. Finish setting up Tailscale, then check again.",
        primaryLabel: "Open Tailscale",
        primaryAction: "OPEN_APP",
        icon: ShieldCheck,
        accent: "mp-text-accent mp-border-accent mp-bg-accent-wash",
      };
  }
}

export type HelpLink = { label: string; href: string };

/** Official documentation only — no third-party tutorials. */
export function helpLinksFor(state: TailscaleState): HelpLink[] {
  switch (state) {
    case "NOT_INSTALLED":
      return [
        { label: "Download for this device", href: "https://tailscale.com/download" },
        { label: "Install guide", href: "https://tailscale.com/kb/1017/install" },
        { label: "Invite your movie partner", href: "https://tailscale.com/kb/1084/sharing" },
      ];
    case "NEEDS_LOGIN":
      return [
        { label: "Sign-in and setup guide", href: "https://tailscale.com/kb/1013/setup" },
        { label: "Invite your movie partner", href: "https://tailscale.com/kb/1084/sharing" },
      ];
    case "DAEMON_UNAVAILABLE":
    case "STOPPED":
    case "NO_USABLE_ADDRESS":
      return [
        { label: "Troubleshooting guide", href: "https://tailscale.com/kb/1023/troubleshooting" },
        { label: "Download for this device", href: "https://tailscale.com/download" },
      ];
    default:
      return [
        { label: "Tailscale documentation", href: "https://tailscale.com/kb" },
        { label: "Invite your movie partner", href: "https://tailscale.com/kb/1084/sharing" },
      ];
  }
}

export function TailscaleSetupView({
  readiness,
  inviteNotice,
  isRefreshing,
  openError,
  onRefresh,
  onOpenSetup,
}: TailscaleSetupViewProps) {
  const content = contentFor(readiness.state);
  const StateIcon = content.icon;
  const refreshLabel = refreshLabelFor(readiness.state);
  const helpLinks = helpLinksFor(readiness.state);

  return (
    <div className="mp-screen-scroll mp-bg-canvas mp-text-fg" data-testid="tailscale-setup">
      <SilkBackground />
      <main className="tailscale-layout">
        <section className="tailscale-main">
          <div
            className={`flex h-14 w-14 items-center justify-center rounded-full border ${content.accent}`}
          >
            <StateIcon className="h-6 w-6" strokeWidth={1.6} />
          </div>

          <span className="mt-6 text-[11px] uppercase tracking-[0.28em] mp-text-secondary">
            {content.eyebrow}
          </span>

          <h1 className="tailscale-heading font-serif-display">
            {content.title}
          </h1>

          <p className="tailscale-lead mp-text-secondary">
            {content.description}
          </p>

          {inviteNotice && <p role="status" className="mt-4 text-sm mp-text-fg">{inviteNotice}</p>}
          <div className="mp-equal-actions tailscale-actions">
            <CinemaButton
              icon={ExternalLink}
              onClick={() => {
                onOpenSetup(content.primaryAction);
              }}
            >
              {content.primaryLabel}
            </CinemaButton>
            <CinemaButton variant="ghost" icon={RefreshCw} iconPos="left"
              onClick={onRefresh} disabled={isRefreshing} aria-busy={isRefreshing}
            >
              {isRefreshing ? "Checking connection…" : refreshLabel}
            </CinemaButton>
          </div>

          {openError && (
            <p role="alert" className="mt-5 max-w-xl text-sm leading-relaxed mp-text-danger">
              {openError}
            </p>
          )}

          <details className="tailscale-help">
            <summary>Troubleshooting</summary>
            {readiness.message && readiness.message !== content.description && (
              <p className="mp-text-secondary">{readiness.message}</p>
            )}
            <ul data-testid="tailscale-help-links">
              {helpLinks.map((link) => (
                <li key={link.href}>
                  <a href={link.href} target="_blank" rel="noreferrer">
                    {link.label} <ExternalLink size={13} aria-hidden="true" />
                  </a>
                </li>
              ))}
            </ul>
          </details>
        </section>
      </main>
    </div>
  );
}
