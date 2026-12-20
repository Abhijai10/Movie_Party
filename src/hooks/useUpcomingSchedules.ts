import { useCallback, useEffect, useRef, useState } from "react";
import { listSchedules, type AppSnapshot, type StoredSchedule } from "../backend/appRuntime";

function filterUpcoming(schedules: StoredSchedule[]): StoredSchedule[] {
  return schedules.filter(
    (schedule) =>
      schedule.status !== "Cancelled" &&
      schedule.status !== "Completed" &&
      schedule.scheduledStartUtcMs > Date.now() - 24 * 3600_000,
  );
}

/**
 * Upcoming schedules and their honest card data, extracted from AppShell
 * (M3C): the home-visible refresh (§53), the media-filename cache, and the
 * PRELOAD_STATE progress mapping (§57). These three always move together —
 * a schedule card needs all three — so they own one hook instead of three
 * effects interleaved with rendering concerns.
 */
export function useUpcomingSchedules(params: {
  homeVisible: boolean;
  media: AppSnapshot["media"];
  transfer: AppSnapshot["transfer"];
}) {
  const [upcoming, setUpcoming] = useState<StoredSchedule[]>([]);
  const [upcomingState, setUpcomingState] = useState<"loading" | "ready" | "error">("loading");
  const request = useRef(0);
  const [preloadProgress, setPreloadProgress] = useState<Record<string, number>>({});
  const mediaNameCache = useRef<Record<string, string>>({});
  const { homeVisible, media, transfer } = params;

  // One filter for every refresh: a cancelled/completed/stale schedule must
  // never reappear in Upcoming, wherever the refresh came from.
  const refreshUpcoming = useCallback(async () => {
    const version = ++request.current;
    setUpcomingState("loading");
    try {
      const loaded = filterUpcoming(await listSchedules());
      if (request.current !== version) return;
      setUpcoming(loaded);
      setUpcomingState("ready");
    } catch {
      if (request.current === version) setUpcomingState("error");
    }
  }, []);

  const retireRead = useCallback(() => { request.current++; }, []);
  useEffect(() => {
    if (!homeVisible) return;
    void refreshUpcoming();
    return retireRead;
  }, [homeVisible, refreshUpcoming, retireRead]);

  // Media filenames by id — feeds the Upcoming cards' honest titles.
  useEffect(() => {
    if (media) {
      mediaNameCache.current[media.mediaId] = media.filename;
    }
  }, [media]);

  // (§57): PRELOAD_STATE progress arrives via snapshots' transfer when the
  // schedule's media is the active transfer. Map it onto cards.
  useEffect(() => {
    if (transfer && media) {
      const mediaId = media.mediaId;
      const percent = transfer.bytesTotal ? transfer.bytesAvailable / transfer.bytesTotal : 0;
      setPreloadProgress((previous) => {
        const next = { ...previous };
        for (const schedule of upcoming) {
          if (schedule.mediaId === mediaId) {
            next[schedule.scheduleId] = percent;
          }
        }
        return next;
      });
    }
    // Deliberately keyed on the transfer/media identity, not on `upcoming`:
    // re-running when the list refreshes would stamp stale percentages.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [transfer?.bytesAvailable, media?.mediaId]);

  const mediaName = useCallback(
    (mediaId: string) => mediaNameCache.current[mediaId] ?? mediaId,
    [],
  );

  return { upcoming, upcomingState, preloadProgress, mediaName, refreshUpcoming };
}
