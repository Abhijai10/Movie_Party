// The shape the desktop sends to the phone page (`/api/state` → `state`) and
// what the fixture renders. Kept beside the fixture because the real page is
// plain JavaScript; this file is the typed stand-in for its input.

export type MobileRoomView = {
  serverTimeMs: number;
  protocolVersion: number;
  projection: { instance: string; revision: number; grantEpoch: number; roomGeneration: number; source: string; issuedAtMs: number };
  actions: string[];
  screen: string;
  room: {
    active: boolean;
    state: string;
    role: string;
    hostOnlyControls: boolean;
  };
  playback: {
    transportAvailable: boolean;
    state: string;
    positionMs: number;
    durationMs: number | null;
    bufferedAheadMs: number;
    error: string | null;
  };
  participants: { name: string; role: string; connected: boolean; ready: boolean }[];
  chat: { id: string; sender: string; body: string }[];
  reactions: { id: string; sender: string; reaction: string }[];
  allowedReactions: string[];
  watchlist: {
    entryId: string;
    title: string;
    year: number | null;
    sourceKind: string;
    addedBy: string;
  }[];
  schedules: { scheduleId: string; title: string; startsAtMs: number; status: string }[];
  pendingSchedule: { scheduleId: string; title: string; startsAtMs: number } | null;
  device: { id: string; name: string; platform: string; capabilities: string[] };
  error: string | null;
};
