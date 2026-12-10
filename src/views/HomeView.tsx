import { motion } from "framer-motion";
import { ArrowRight, Bookmark, CalendarDays, Film, Play, Settings, Ticket, UserPlus, Users } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { StoredSchedule } from "../backend/appRuntime";
import { MovieCarouselHero } from "../components/mp/MovieCarouselHero";
import { SilkBackground } from "../components/mp/SilkBackground";
import { StatusIndicator } from "../components/mp/StatusIndicator";
import logoMark from "../assets/logo_mark.png";

type HomeViewProps = {
  /**
   * M9A: the four primary workflows start here. `source` is the intelligent
   * default the starter carries into the create screen, so choosing "Watch a
   * local movie" never asks the user to pick a source again.
   */
  onCreate: (source?: "local" | "stream") => void;
  onJoin: () => void;
  /** (§53): persisted upcoming schedules. */
  upcoming: StoredSchedule[];
  /** Latest preload progress per schedule id (0..1), from PRELOAD_STATE. */
  preloadProgress: Record<string, number>;
  /** Local media names by media id, for honest card titles. */
  mediaNameById: (mediaId: string) => string;
  /** (§55–§62): open Settings. */
  onOpenSettings: () => void;
  /** (§18): open the Schedule form. */
  onOpenSchedule: () => void;
  /** Open the Friends tab (invite links + friend list). */
  onOpenFriends: () => void;
  /** M9B: open the shared watchlist. */
  onOpenWatchlist: () => void;
  /** F39: cancel a pending schedule. Absent when the caller cannot cancel. */
  onCancelSchedule?: (scheduleId: string) => void;
};

/**
 * Whether a stored schedule can still be cancelled (F39).
 *
 * A schedule that already ran, or was cancelled, has nothing left to cancel —
 * offering the action there would be a lie, and re-cancelling a completed
 * party would be destructive. Everything pending is cancellable.
 */
export function canCancelSchedule(status: string): boolean {
  return status !== "Cancelled" && status !== "Completed";
}

/**
 * Header action chip — an unmistakable BUTTON: icon + label + border +
 * background affordance. The hero's decorative words ("Cinema · Sync ·
 * Together") stay plain and low-contrast, so controls never blend into
 * copy.
 */
function NavChip({
  icon: Icon,
  label,
  onClick,
  testId,
  iconOnly = false,
}: {
  icon: LucideIcon;
  label: string;
  onClick: () => void;
  testId: string;
  iconOnly?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-label={label}
      title={label}
      data-testid={testId}
      className="flex items-center gap-2 px-3.5 py-2 rounded-full border border-white/12 bg-white/[0.06] hover:bg-white/[0.12] hover:border-white/25 transition text-white/75 hover:text-white"
    >
      <Icon className="w-4 h-4" strokeWidth={1.7} />
      {iconOnly ? null : <span className="text-[11px] tracking-[0.18em] uppercase">{label}</span>}
    </button>
  );
}

export function HomeView({
  onCreate,
  onJoin,
  upcoming,
  preloadProgress,
  mediaNameById,
  onOpenSettings,
  onOpenSchedule,
  onOpenFriends,
  onOpenWatchlist,
  onCancelSchedule,
}: HomeViewProps) {
  const mediaNameFor = mediaNameById;
  const preloadPercentLabel = (scheduleId: string): string => {
    const percent = preloadProgress[scheduleId];
    return percent != null ? String(Math.round(percent * 100)) : "0";
  };
  return (
    <div className="relative w-full min-h-screen flex flex-col" data-testid="home-screen">
      <div className="fixed inset-0 pointer-events-none">
        <SilkBackground />
      </div>

      <header className="home-header relative z-10 flex flex-wrap items-center justify-between gap-4 px-12 pt-8">
        <div className="flex items-center gap-3">
          <img
            src={logoMark}
            alt="Movie Party logo"
            className="w-9 h-9 rounded-full object-cover"
            style={{ boxShadow: "0 0 24px rgba(159,122,234,0.4)" }}
          />
          <span className="font-serif-display text-xl tracking-tight text-white">Movie Party</span>
        </div>
        <div
          className="hidden lg:flex items-center gap-6 text-[11px] tracking-[0.32em] uppercase text-white/30 select-none"
          aria-hidden="true"
        >
          <span>Cinema</span>
          <span className="w-px h-3 bg-white/10" />
          <span>Sync</span>
          <span className="w-px h-3 bg-white/10" />
          <span>Together</span>
        </div>
        <div className="home-header-actions flex items-center gap-2.5">
          <NavChip
            icon={CalendarDays}
            label="Schedule"
            onClick={onOpenSchedule}
            testId="home-schedule-btn"
          />
          <NavChip icon={Users} label="Friends" onClick={onOpenFriends} testId="home-friends-btn" />
          <NavChip
            icon={Bookmark}
            label="Watchlist"
            onClick={onOpenWatchlist}
            testId="home-watchlist-btn"
          />
          <NavChip
            icon={Settings}
            label="Settings"
            onClick={onOpenSettings}
            testId="home-settings-btn"
            iconOnly
          />
          <StatusIndicator state="sync" label="Strict Sync" className="home-header-status" />
        </div>
      </header>

      <main className="home-main relative z-10 max-w-[1300px] w-full mx-auto px-12 py-10 grid grid-cols-12 gap-10 items-center flex-1">
        <motion.section
          initial={{ opacity: 0, y: 24 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.9, ease: [0.22, 1, 0.36, 1] }}
          className="col-span-12 lg:col-span-6 flex flex-col pt-4"
        >
          <span className="text-[11px] tracking-[0.32em] uppercase text-white/50 mb-6">
            ● Welcome back
          </span>

          <h1 className="home-hero-title font-serif-display text-white text-[68px] xl:text-[84px] leading-[0.94] tracking-[-0.02em]">
            What are we
            <br />
            <span className="italic text-white/90">watching</span>{" "}
            <span className="inline-block relative">
              tonight?
              <motion.span
                initial={{ scaleX: 0 }}
                animate={{ scaleX: 1 }}
                transition={{ delay: 0.7, duration: 1 }}
                className="absolute -bottom-1 left-0 right-0 h-[2px] origin-left"
                style={{ background: "linear-gradient(90deg, #9F7AEA, transparent)" }}
              />
            </span>
          </h1>

          <p className="mt-8 text-white/60 text-base leading-relaxed max-w-md">
            A private movie night where playback stays perfectly in sync. Two seats, one cinema —
            dim the room and press play together.
          </p>

          {/* M9A: the four primary workflows, in the order the request names
              them. Each row is one decision: the source (local / online) or
              the direction (join / invite) — never a technical setting. */}
          <section className="home-start" aria-labelledby="home-start-heading">
            <h2 id="home-start-heading" className="home-start-eyebrow">
              Start tonight
            </h2>
            <ul className="home-start-list">
              {(
                [
                  {
                    key: "local",
                    icon: Film,
                    title: "Watch a local movie",
                    detail: "A film already on this device. No account needed.",
                    testId: "home-create-party-btn",
                    primary: true,
                    onClick: () => {
                      onCreate("local");
                    },
                  },
                  {
                    key: "online",
                    icon: Play,
                    title: "Watch online",
                    detail: "Play from YouTube or a site you are already signed in to.",
                    testId: "home-watch-online-btn",
                    primary: false,
                    onClick: () => {
                      onCreate("stream");
                    },
                  },
                  {
                    key: "join",
                    icon: Ticket,
                    title: "Join a party",
                    detail: "Use the invite a friend sent you.",
                    testId: "home-join-party-btn",
                    primary: false,
                    onClick: onJoin,
                  },
                  {
                    key: "invite",
                    icon: UserPlus,
                    title: "Invite a friend",
                    detail: "Send one link over Messages or WhatsApp.",
                    testId: "home-invite-friend-btn",
                    primary: false,
                    onClick: onOpenFriends,
                  },
                ] as const
              ).map((option) => (
                <li key={option.key}>
                  <button
                    type="button"
                    className={`home-start-option${option.primary ? " is-primary" : ""}`}
                    onClick={option.onClick}
                    data-testid={option.testId}
                  >
                    <span className="home-start-icon" aria-hidden="true">
                      <option.icon className="w-5 h-5" strokeWidth={1.6} />
                    </span>
                    <span className="home-start-text">
                      <span className="home-start-title">{option.title}</span>
                      <span className="home-start-detail">{option.detail}</span>
                    </span>
                    <ArrowRight className="home-start-go" aria-hidden="true" strokeWidth={1.6} />
                  </button>
                </li>
              ))}
            </ul>
          </section>

          <div className="home-trust mt-12 flex flex-wrap items-center gap-6 text-[11px] tracking-[0.24em] uppercase text-white/40">
            <StatusIndicator state="ready" label="Strict sync on" />
            <span className="w-px h-3 bg-white/15" />
            <span>End-to-end private</span>
            <span className="w-px h-3 bg-white/15" />
            <span>2 seats only</span>
          </div>

          {/* UI_UX_SPEC §53 — Upcoming parties with preload progress.
              Honest states only: a card shows the REAL schedule status
              from storage; "Waiting for partner to come online" when the
              guest is offline (§19). Nothing is faked. */}
          {upcoming.length > 0 ? (
            <section className="mt-10" data-testid="home-upcoming" aria-label="Upcoming parties">
              <p className="text-[11px] tracking-[0.28em] uppercase text-white/45 mb-3">Upcoming</p>
              <ul className="space-y-3">
                {upcoming.map((schedule) => (
                  <li
                    key={schedule.scheduleId}
                    className="rounded-xl border border-white/10 bg-white/[0.03] px-5 py-4"
                    data-testid={`upcoming-card-${schedule.scheduleId}`}
                  >
                    <div className="flex items-baseline justify-between gap-4">
                      <p className="text-sm text-white/85 truncate">
                        {mediaNameFor(schedule.mediaId)}
                      </p>
                      <p className="text-xs text-white/50 shrink-0">
                        {new Date(schedule.scheduledStartUtcMs).toLocaleString(undefined, {
                          weekday: "short",
                          hour: "numeric",
                          minute: "2-digit",
                        })}
                      </p>
                    </div>
                    <div className="mt-1.5 flex items-end justify-between gap-4">
                      <p className="text-xs text-white/45">
                        {schedule.status === "WaitingForPeer" ||
                        schedule.status === "WaitingForGuest"
                          ? "Waiting for your partner to come online"
                          : schedule.status === "Transferring"
                            ? `Preload ${preloadPercentLabel(schedule.scheduleId)}% complete`
                            : schedule.status === "Cancelled"
                              ? "Cancelled"
                              : schedule.status === "PreloadFailed"
                                ? "Preload failed — retry from the schedule"
                                : schedule.status === "Accepted"
                                  ? "Accepted — reminders set"
                                  : "Ready to preload"}
                      </p>
                      {/* F39: cancellation had no UI at all — a cancelled
                          schedule was a state nothing could produce. Only
                          offered while there is still something to cancel. */}
                      {onCancelSchedule && canCancelSchedule(schedule.status) ? (
                        <button
                          type="button"
                          onClick={() => {
                            onCancelSchedule(schedule.scheduleId);
                          }}
                          className="shrink-0 text-xs tracking-wider uppercase text-white/50 hover:text-white transition"
                          data-testid={`cancel-schedule-${schedule.scheduleId}`}
                        >
                          Cancel
                        </button>
                      ) : null}
                    </div>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
        </motion.section>

        <motion.section
          initial={{ opacity: 0, scale: 0.95 }}
          animate={{ opacity: 1, scale: 1 }}
          transition={{ duration: 1.2, ease: "easeOut", delay: 0.2 }}
          className="col-span-12 lg:col-span-6 lg:sticky lg:top-8 h-[600px] relative"
        >
          <MovieCarouselHero />
        </motion.section>
      </main>
    </div>
  );
}
