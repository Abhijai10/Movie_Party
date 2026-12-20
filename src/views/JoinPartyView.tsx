import { m } from "framer-motion";
import { ArrowLeft, ArrowRight, Check, ClipboardPaste, Copy } from "lucide-react";
import { useEffect, useState } from "react";
import { CinemaButton } from "../components/mp/CinemaButton";
import { MovieTicket } from "../components/mp/MovieTicket";
import { SilkBackground } from "../components/mp/SilkBackground";
import { StatusIndicator } from "../components/mp/StatusIndicator";
import { previewInviteRoomCode } from "../invites/deepLinks";
import { rememberPendingRoomInvite, recallPendingRoomInvite } from "../invites/linkRouting";
import { inviteExpiryCopy, previewRoomInvite } from "../invites/roomPreview";

type JoinPartyViewProps = {
  isJoining: boolean;
  error: string | null;
  initialInvite?: string;
  onBack: () => void;
  onJoin: (inviteCode: string) => Promise<boolean>;
};

export function JoinPartyView({
  isJoining,
  error,
  initialInvite = "",
  onBack,
  onJoin,
}: JoinPartyViewProps) {
  const [code, setCode] = useState(() => initialInvite || (recallPendingRoomInvite() ?? ""));
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (initialInvite) {
      setCode(initialInvite);
    }
  }, [initialInvite]);

  const paste = async () => {
    try {
      const text = await navigator.clipboard.readText();
      setCode(text.trim());
    } catch {
      /* clipboard unavailable */
    }
  };

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      setTimeout(() => {
        setCopied(false);
      }, 1500);
    } catch {
      /* clipboard unavailable */
    }
  };

  const trimmed = code.trim();
  const preview = trimmed ? previewRoomInvite(trimmed) : null;

  const join = async () => {
    if (!trimmed || preview == null || !preview.ok) return;
    const joined = await onJoin(trimmed);
    if (joined) rememberPendingRoomInvite(null);
  };

  useEffect(() => {
    // Remember only a link that parsed: a restart should land on a preview,
    // never on a known-bad string.
    if (preview?.ok) {
      rememberPendingRoomInvite(trimmed);
    }
  }, [preview?.ok, trimmed]);

  const displayCode = (() => {
    const roomCode = previewInviteRoomCode(code);
    // The ticket is decorative; a 22-character room code overflows it, and the
    // full value is in the field and preview card.
    return roomCode.length > 10 ? `${roomCode.slice(0, 10)}…` : roomCode;
  })();

  return (
    <div className="relative min-h-screen w-full overflow-x-hidden">
      <SilkBackground variant="warm" />

      <header className="relative z-10 flex items-center justify-between px-6 md:px-12 pt-6 md:pt-8">
        <button
          type="button"
          onClick={onBack}
          className="flex items-center gap-2 mp-text-secondary hover:mp-text-fg transition text-sm tracking-wider"
          data-testid="join-back-btn"
        >
          <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Back
        </button>
        <span className="text-[11px] tracking-[0.28em] uppercase mp-text-muted">
          Guest entrance
        </span>
      </header>

      <main className="relative z-10 max-w-[1300px] mx-auto px-6 md:px-12 mt-4 md:mt-6 pb-10 grid grid-cols-12 gap-8 lg:gap-12 items-start lg:items-center min-h-[calc(100vh-120px)]">
        <m.section
          initial={{ opacity: 0, x: -30 }}
          animate={{ opacity: 1, x: 0 }}
          transition={{ duration: 1, ease: [0.22, 1, 0.36, 1] }}
          className="hidden lg:col-span-6 lg:flex items-center justify-center"
        >
          <MovieTicket code={displayCode} />
        </m.section>

        <m.section
          initial={{ opacity: 0, x: 30 }}
          animate={{ opacity: 1, x: 0 }}
          transition={{ duration: 1, ease: [0.22, 1, 0.36, 1], delay: 0.1 }}
          className="col-span-12 lg:col-span-6"
        >
          <span className="text-[11px] tracking-[0.32em] uppercase mp-text-muted">
            ● You've been invited
          </span>
          <h1 className="font-serif-display mp-text-fg text-[42px] md:text-[64px] leading-[0.94] tracking-tight mt-5">
            Your friend
            <br />
            <span className="italic">invited you.</span>
          </h1>
          <p className="mt-6 mp-text-secondary text-base leading-relaxed max-w-md">
            Review the room below, then enter the private cinema. Two seats, one screen,
            perfectly synchronized.
          </p>

          <div className="mt-10 max-w-md">
            <label className="text-[11px] tracking-[0.24em] uppercase mp-text-muted">
              Movie Party invite link
            </label>

            <div className="mt-3 relative flex items-center rounded-xl border mp-border-rule mp-bg-wash focus-within:mp-border-accent transition">
              <input
                type="text"
                value={code}
                onChange={(e) => {
                  setCode(e.target.value);
                }}
                placeholder="movieparty://join/..."
                maxLength={4096}
                className="min-w-0 flex-1 bg-transparent px-4 py-3.5 mp-text-fg text-sm tracking-[0.04em] font-mono-mp placeholder:mp-text-muted focus:outline-none"
                data-testid="join-code-input"
              />
              <button
                type="button"
                onClick={() => void paste()}
                className="px-3 py-2 mp-text-secondary hover:mp-text-fg text-xs tracking-widest uppercase flex items-center gap-1.5 border-l mp-border-rule"
                data-testid="join-paste-btn"
              >
                <ClipboardPaste className="w-3.5 h-3.5" /> Paste
              </button>
              <button
                type="button"
                onClick={() => void copy()}
                disabled={!code}
                className="px-3 py-2 mp-text-secondary hover:mp-text-fg text-xs tracking-widest uppercase flex items-center gap-1.5 border-l mp-border-rule disabled:opacity-30"
                data-testid="join-copy-btn"
              >
                {copied ? (
                  <Check className="w-3.5 h-3.5 mp-text-success" />
                ) : (
                  <Copy className="w-3.5 h-3.5" />
                )}
                {copied ? "Copied" : "Copy"}
              </button>
            </div>

            <p className="mt-2 text-[11px] mp-text-muted" data-testid="join-paste-hint">
              If the link didn't open Movie Party by itself, paste it here. Chat apps don't always
              make custom links clickable.
            </p>

            {preview?.ok ? (
              <div
                className="mt-4 rounded-xl border mp-border-rule mp-bg-wash px-4 py-3.5"
                data-testid="join-preview"
              >
                <div className="flex items-center justify-between">
                  <span className="text-[11px] tracking-[0.24em] uppercase mp-text-muted">
                    Room preview
                  </span>
                  <span className="font-mono-mp text-sm mp-text-fg" data-testid="join-preview-room">
                    {preview.roomCode}
                  </span>
                </div>
                <dl className="mt-2 grid grid-cols-2 gap-x-4 gap-y-1 text-[11px] mp-text-muted">
                  <dt>Invitation</dt>
                  <dd className="mp-text-secondary" data-testid="join-preview-expiry">
                    {inviteExpiryCopy(preview.expiresInMs)}
                  </dd>
                  <dt>Room version</dt>
                  <dd className="font-mono-mp mp-text-secondary">
                    {String(preview.protocolMajor)}.{String(preview.protocolMinor)}
                  </dd>
                  <dt>Host</dt>
                  <dd className="font-mono-mp mp-text-secondary" data-testid="join-preview-host">
                    {preview.hostAddress ?? "Hidden until you join"}
                  </dd>
                </dl>
                <p className="mt-2 text-[11px] leading-relaxed mp-text-muted">
                  Joining opens a private connection to the host. Movie Party verifies the room
                  again before you enter; this preview is not a shortcut past that check.
                </p>
              </div>
            ) : null}

            {preview != null && !preview.ok ? (
              <div
                className="mt-4 rounded-xl border mp-border-warning mp-bg-warning-wash px-4 py-3 text-[12px] mp-text-warning"
                role="alert"
                data-testid="join-preview-error"
              >
                {preview.message}
              </div>
            ) : null}

            <div className="mt-4">
              <StatusIndicator
                state="waiting"
                label={
                  isJoining
                    ? "Opening a secure path to the room..."
                    : preview?.ok
                      ? "Invitation ready to open"
                      : "Waiting for your invite"
                }
              />
            </div>

            {error ? (
              <div
                className="mt-4 flex items-center gap-2 mp-text-danger text-xs tracking-wider"
                role="alert"
                data-testid="join-error"
              >
                {error}
              </div>
            ) : null}

            <div className="mt-8">
              <CinemaButton
                onClick={() => {
                  void join();
                }}
                icon={ArrowRight}
                disabled={!trimmed || preview == null || !preview.ok || isJoining}
                data-testid="join-cinema-btn"
              >
                {preview?.ok ? `Join ${preview.roomCode}` : "Join Cinema"}
              </CinemaButton>
            </div>
          </div>
        </m.section>
      </main>
    </div>
  );
}
