import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "@/lib/api";
import { createLocalStore, readJson } from "@/lib/localStore";
import { IDLE_PLAYER, isPlaying, type PlayerState } from "@/lib/player";
import { QUEUE_STORAGE_KEY, readStoredQueue, upcomingOf, type Queue } from "@/lib/queue";
import type { LyricLine, Song, Track } from "@/lib/song";
import { isVideoId } from "@/lib/youtube";
import type { Player } from "@/components/player/usePlayer";

type View = Pick<PlayerState, "videoId" | "status" | "durationMs" | "volume" | "muted" | "error" | "ad">;

const SEEK_SETTLE_MS = 1500;
const SEEK_TOLERANCE_MS = 1000;
const DRIFT_RESYNC_MS = 350;
const SOUND_SAVE_DEBOUNCE_MS = 150;
const NO_LINES: readonly LyricLine[] = [];
const NO_TRACKS: readonly Track[] = [];

const soundStore = createLocalStore<Pick<PlayerState, "volume" | "muted">>("lyrics-player:sound", (raw) => {
  const stored = readJson(raw);
  const { volume, muted } = typeof stored === "object" && stored !== null ? (stored as Record<string, unknown>) : {};
  return {
    volume: typeof volume === "number" && Number.isInteger(volume) && volume >= 0 && volume <= 100 ? volume : IDLE_PLAYER.volume,
    muted: typeof muted === "boolean" ? muted : IDLE_PLAYER.muted,
  };
});

type StoredPosition = { videoId: string; positionMs: number; durationMs: number };

const positionStore = createLocalStore<StoredPosition | null>("lyrics-player:position", (raw) => {
  const stored = readJson(raw);
  if (typeof stored !== "object" || stored === null) return null;
  const { videoId, positionMs, durationMs } = stored as Record<string, unknown>;
  if (typeof videoId !== "string" || !isVideoId(videoId)) return null;
  if (typeof positionMs !== "number" || !Number.isFinite(positionMs) || positionMs < 0) return null;
  return {
    videoId,
    positionMs,
    durationMs: typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs >= 0 ? durationMs : 0,
  };
});

function viewOf(state: PlayerState): View {
  return {
    videoId: state.videoId,
    status: state.status,
    durationMs: state.durationMs,
    volume: state.volume,
    muted: state.muted,
    error: state.error,
    ad: state.ad,
  };
}

function sameView(a: View, b: View): boolean {
  return (
    a.videoId === b.videoId &&
    a.status === b.status &&
    a.durationMs === b.durationMs &&
    a.volume === b.volume &&
    a.muted === b.muted &&
    a.error === b.error &&
    a.ad === b.ad
  );
}

function sameTrackList(a: readonly Track[], b: readonly Track[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (
      a[i].videoId !== b[i].videoId ||
      a[i].title !== b[i].title ||
      a[i].artist !== b[i].artist ||
      a[i].durationSec !== b[i].durationSec
    ) {
      return false;
    }
  }
  return true;
}

function sameQueue(a: Queue | null, b: Queue | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.index === b.index &&
    sameTrackList(a.tracks, b.tracks) &&
    sameTrackList(upcomingOf(a), upcomingOf(b))
  );
}

function send(request: Promise<unknown>): void {
  request.catch(() => {});
}

function readRawQueue(): string | null {
  try {
    return localStorage.getItem(QUEUE_STORAGE_KEY);
  } catch {
    return null;
  }
}

type InitialBootstrap = {
  queue: Queue | null;
  rawQueue: string | null;
  view: View;
  initialPosMs: number;
};

function readInitialBootstrap(): InitialBootstrap {
  const rawQueue = readRawQueue();
  const queue = readStoredQueue();
  const sound = soundStore.read();
  const initialTrack = queue ? (queue.tracks[queue.index] ?? null) : null;
  const savedPos = positionStore.read();
  const matchedPos = savedPos && initialTrack && savedPos.videoId === initialTrack.videoId ? savedPos : null;
  const durationMs =
    matchedPos && matchedPos.durationMs > 0 ? matchedPos.durationMs : (initialTrack?.durationSec ?? 0) * 1000;
  return {
    queue,
    rawQueue,
    view: {
      ...viewOf(IDLE_PLAYER),
      videoId: initialTrack?.videoId ?? null,
      durationMs,
      ...sound,
    },
    initialPosMs: matchedPos ? matchedPos.positionMs : 0,
  };
}

export type MiniPlayerController = {
  track: Track | null;
  tracks: readonly Track[];
  currentIndex: number;
  upcoming: readonly Track[];
  title: string;
  artist: string;
  lines: readonly LyricLine[];
  alone: boolean;
  hasPrevious: boolean;
  hasNext: boolean;
  player: Player;
  previous: () => void;
  next: () => void;
  jumpTo: (videoId: string) => void;
  exitMini: () => void;
  refresh: () => void;
};

/**
 * 투명 미니 플레이어 창 전용 상태 훅.
 * - Rust 오디오 엔진(`player:changed`)을 직접 구독해 메인 창이 숨김·절전(TrySuspend) 상태여도 120Hz+ GPU 진행 막대와 실시간 가사를 유지한다.
 * - 전체 재생목록·자동 재생 예정 곡은 같은 origin의 `localStorage`(`lyrics-player:queue`)와 `songs:get`(SQLite 가사)에서 즉시 동기화한다.
 * - 곡 넘김·특정 곡 선택은 `player:triggerKey`·`player:jumpTo`를 통해 메인 창 큐 로직에 위임한다.
 */
export function useMiniPlayerState(): MiniPlayerController {
  const [bootstrap] = useState(readInitialBootstrap);
  const [queue, setQueue] = useState<Queue | null>(bootstrap.queue);
  const [song, setSong] = useState<Song | null>(null);
  const [view, setView] = useState<View>(bootstrap.view);

  const stateRef = useRef<PlayerState>({
    ...IDLE_PLAYER,
    videoId: bootstrap.view.videoId,
    durationMs: bootstrap.view.durationMs,
    volume: bootstrap.view.volume,
    muted: bootstrap.view.muted,
  });
  const lastQueueRawRef = useRef<string | null>(bootstrap.rawQueue);
  const anchorRef = useRef({ posMs: bootstrap.initialPosMs, perfMs: 0 });
  const syncAnchorRef = useRef({ posMs: bootstrap.initialPosMs, perfMs: 0 });
  const pendingSeekRef = useRef<{ ms: number; until: number } | null>(null);
  const viewSoundRef = useRef({ volume: bootstrap.view.volume, muted: bootstrap.view.muted });
  const soundPrefRef = useRef({ volume: bootstrap.view.volume, muted: bootstrap.view.muted });
  const airplayActiveRef = useRef(false);
  const soundSaveTimerRef = useRef<number | undefined>(undefined);
  const soundDirtyRef = useRef(false);
  const [clockVersion, setClockVersion] = useState(0);
  const bumpClock = useCallback(() => setClockVersion((v) => v + 1), []);

  const flushSoundSave = useCallback(() => {
    window.clearTimeout(soundSaveTimerRef.current);
    soundSaveTimerRef.current = undefined;
    if (!soundDirtyRef.current) return;
    soundDirtyRef.current = false;
    soundStore.write(soundPrefRef.current);
  }, []);

  const scheduleSoundSave = useCallback(() => {
    soundDirtyRef.current = true;
    window.clearTimeout(soundSaveTimerRef.current);
    soundSaveTimerRef.current = window.setTimeout(flushSoundSave, SOUND_SAVE_DEBOUNCE_MS);
  }, [flushSoundSave]);

  useEffect(() => {
    const onUnload = () => flushSoundSave();
    window.addEventListener("beforeunload", onUnload);
    window.addEventListener("pagehide", onUnload);
    return () => {
      flushSoundSave();
      window.removeEventListener("beforeunload", onUnload);
      window.removeEventListener("pagehide", onUnload);
    };
  }, [flushSoundSave]);

  const syncQueueFromStorage = useCallback((rawOverride?: string | null) => {
    const raw = rawOverride !== undefined ? rawOverride : readRawQueue();
    if (raw === lastQueueRawRef.current) return;
    lastQueueRawRef.current = raw;
    const next = readStoredQueue();
    setQueue((prev) => (sameQueue(prev, next) ? prev : next));
  }, []);

  const receive = useCallback(
    (incoming: PlayerState) => {
      const prev = stateRef.current;
      const trackChanged = incoming.videoId !== prev.videoId;
      let normalized = incoming;
      if (incoming.durationMs === 0 && incoming.status === "paused" && incoming.videoId) {
        const saved = positionStore.read();
        if (saved && saved.videoId === incoming.videoId && saved.durationMs > 0) {
          normalized = { ...incoming, durationMs: saved.durationMs };
        }
      }

      stateRef.current = normalized;
      const nowPerf = performance.now();
      const transit = normalized.status === "playing" && normalized.at > 0 ? Math.max(0, Date.now() - normalized.at) : 0;
      const incomingPos = normalized.positionMs + transit;
      anchorRef.current = { posMs: incomingPos, perfMs: nowPerf };

      if (trackChanged || normalized.status !== prev.status || normalized.durationMs !== prev.durationMs) {
        syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
        bumpClock();
      } else if (normalized.status === "playing") {
        const expected = syncAnchorRef.current.posMs + Math.max(0, nowPerf - syncAnchorRef.current.perfMs);
        if (Math.abs(incomingPos - expected) > DRIFT_RESYNC_MS) {
          syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
          bumpClock();
        }
      } else if (Math.abs(incomingPos - syncAnchorRef.current.posMs) > 50) {
        syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
        bumpClock();
      }

      viewSoundRef.current = { volume: normalized.volume, muted: normalized.muted };
      setView((current) => {
        const next = viewOf(normalized);
        return sameView(current, next) ? current : next;
      });
      if (trackChanged) syncQueueFromStorage();
    },
    [bumpClock, syncQueueFromStorage],
  );

  useEffect(() => {
    let notified = false;
    const stopPlayer = api.onPlayerState((state) => {
      notified = true;
      receive(state);
    });
    api.playerState().then(
      (state) => {
        if (!notified) receive(state);
      },
      () => {},
    );

    const stopAirPlay = api.onAirPlayState((ap) => {
      airplayActiveRef.current = ap.status === "connected" || ap.status === "connecting" || ap.status === "reconnecting";
    });
    api.airplayState().then(
      (ap) => {
        airplayActiveRef.current = ap.status === "connected" || ap.status === "connecting" || ap.status === "reconnecting";
      },
      () => {},
    );

    const onStorage = (event: StorageEvent) => {
      if (event.key === QUEUE_STORAGE_KEY) {
        syncQueueFromStorage(event.newValue);
      } else if (event.key === null) {
        syncQueueFromStorage();
      }
    };
    const onVisibilityChange = () => {
      if (!document.hidden) syncQueueFromStorage();
    };
    window.addEventListener("storage", onStorage);
    document.addEventListener("visibilitychange", onVisibilityChange);

    return () => {
      stopPlayer();
      stopAirPlay();
      window.removeEventListener("storage", onStorage);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [receive, syncQueueFromStorage]);

  const queueTrack = queue ? (queue.tracks[queue.index] ?? null) : null;
  const activeVideoId = view.videoId ?? queueTrack?.videoId ?? null;

  useEffect(() => {
    if (!activeVideoId) return;
    let cancelled = false;
    api.song(activeVideoId).then(
      (loaded) => {
        if (!cancelled && loaded && loaded.videoId === activeVideoId) {
          setSong(loaded);
        }
      },
      () => {},
    );
    return () => {
      cancelled = true;
    };
  }, [activeVideoId]);

  const activeSong = activeVideoId && song?.videoId === activeVideoId ? song : null;
  const track = useMemo<Track | null>(() => {
    if (queueTrack && (!activeVideoId || queueTrack.videoId === activeVideoId)) return queueTrack;
    if (activeSong) {
      return {
        videoId: activeSong.videoId,
        title: activeSong.title,
        artist: activeSong.artist,
        durationSec: view.durationMs > 0 ? Math.round(view.durationMs / 1000) : null,
        artTrack: activeSong.artTrack ?? undefined,
      };
    }
    return queueTrack;
  }, [queueTrack, activeVideoId, activeSong, view.durationMs]);

  const readMs = useCallback(() => {
    const state = stateRef.current;
    const { posMs, perfMs } = anchorRef.current;
    const elapsed = state.status === "playing" ? Math.max(0, performance.now() - perfMs) : 0;
    const reported = state.durationMs > 0 ? Math.min(posMs + elapsed, state.durationMs) : posMs + elapsed;
    const pending = pendingSeekRef.current;
    if (pending) {
      const settled = Math.abs(reported - pending.ms) < SEEK_TOLERANCE_MS || performance.now() > pending.until;
      if (!settled) return pending.ms;
      pendingSeekRef.current = null;
    }
    return reported;
  }, []);

  const readSound = useCallback(() => viewSoundRef.current, []);

  const togglePlay = useCallback(() => {
    const playingNow = isPlaying(stateRef.current.status);
    send(playingNow ? api.pause() : api.play());
  }, []);

  const seek = useCallback(
    (ms: number) => {
      const { durationMs } = stateRef.current;
      const target = Math.max(0, durationMs > 0 ? Math.min(ms, durationMs) : ms);
      const nowPerf = performance.now();
      pendingSeekRef.current = { ms: target, until: nowPerf + SEEK_SETTLE_MS };
      anchorRef.current = { posMs: target, perfMs: nowPerf };
      syncAnchorRef.current = { posMs: target, perfMs: nowPerf };
      bumpClock();
      send(api.seek(target));
    },
    [bumpClock],
  );

  const setVolume = useCallback(
    (next: number) => {
      const clamped = Math.min(100, Math.max(0, Math.round(next)));
      const muted = clamped > 0 ? false : viewSoundRef.current.muted;
      viewSoundRef.current = { volume: clamped, muted };
      if (!airplayActiveRef.current) {
        soundPrefRef.current = { volume: clamped, muted };
        scheduleSoundSave();
      }
      setView((current) => (current.volume === clamped && current.muted === muted ? current : { ...current, volume: clamped, muted }));
      send(api.setVolume(clamped));
    },
    [scheduleSoundSave],
  );

  const toggleMute = useCallback(() => {
    const next = !viewSoundRef.current.muted;
    viewSoundRef.current = { volume: viewSoundRef.current.volume, muted: next };
    if (!airplayActiveRef.current) {
      soundPrefRef.current = { volume: soundPrefRef.current.volume, muted: next };
      soundDirtyRef.current = true;
      flushSoundSave();
    }
    setView((current) => (current.muted === next ? current : { ...current, muted: next }));
    send(api.setMuted(next));
  }, [flushSoundSave]);

  const previous = useCallback(() => {
    send(api.triggerPlayerKey("previous"));
  }, []);

  const next = useCallback(() => {
    send(api.triggerPlayerKey("next"));
  }, []);

  const jumpTo = useCallback(
    (videoId: string) => {
      if (videoId === stateRef.current.videoId) {
        togglePlay();
        return;
      }
      send(api.jumpToTrack(videoId));
    },
    [togglePlay],
  );

  const exitMini = useCallback(() => {
    flushSoundSave();
    send(api.setWindowMiniMode(false));
  }, [flushSoundSave]);

  const refresh = useCallback(() => {
    syncQueueFromStorage();
    api.playerState().then(receive, () => {});
  }, [receive, syncQueueFromStorage]);

  const clearFlash = useCallback(() => {}, []);

  const playing = isPlaying(view.status);
  const advancing = view.status === "playing";
  const player = useMemo<Player>(
    () => ({
      playing,
      advancing,
      clockVersion,
      flash: null,
      clearFlash,
      durationMs: view.durationMs,
      volume: view.volume,
      muted: view.muted,
      error: view.error,
      ad: view.ad,
      readMs,
      readSound,
      togglePlay,
      seek,
      setVolume,
      toggleMute,
    }),
    [
      playing,
      advancing,
      clockVersion,
      clearFlash,
      view.durationMs,
      view.volume,
      view.muted,
      view.error,
      view.ad,
      readMs,
      readSound,
      togglePlay,
      seek,
      setVolume,
      toggleMute,
    ],
  );

  const tracks = queue?.tracks ?? NO_TRACKS;
  const currentIndex = queue?.index ?? -1;
  const upcoming = useMemo(() => (queue ? upcomingOf(queue) : NO_TRACKS), [queue]);
  const count = tracks.length;
  const alone = count < 2;
  const hasPrevious = currentIndex > 0;
  const hasNext = count > 1 || upcoming.length > 0;
  const title = activeSong?.title || track?.title || "";
  const artist = activeSong?.artist || track?.artist || "";
  const lines = activeSong?.lyricsSynced ? activeSong.lines : NO_LINES;

  return {
    track,
    tracks,
    currentIndex,
    upcoming,
    title,
    artist,
    lines,
    alone,
    hasPrevious,
    hasNext,
    player,
    previous,
    next,
    jumpTo,
    exitMini,
    refresh,
  };
}
