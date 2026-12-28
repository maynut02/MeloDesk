import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { api } from "@/lib/api";
import { MINI_LYRICS_VERSION_KEY } from "@/lib/lyricsPresence";
import { prefersReducedMotion } from "@/lib/motion";
import { IDLE_PLAYER, isPlaying, playbackMessages, type PlayerState } from "@/lib/player";
import {
  clampSeekTarget,
  clampVolume,
  DRIFT_RESYNC_MS,
  positionStore,
  readInterpolatedMs,
  resolveRestoredDurationMs,
  SEEK_SETTLE_MS,
  sendPlayerCommand as send,
  settleIncomingPosition,
  useSoundPersistence,
  type PendingSeek,
  type SoundPref,
} from "@/lib/playerStores";
import { readStoredQueue, upcomingOf, type Queue } from "@/lib/queue";
import type { LyricLine, Track } from "@/lib/song";
import { showToast } from "@/lib/toast";
import type { Player } from "@/components/player/usePlayer";
import { listenForQueueLogin, requestQueueLogin } from "./miniLogin";
import { watchMiniSong, type MiniSong, type MiniSongWatcher } from "./miniSong";

type View = Pick<PlayerState, "videoId" | "status" | "durationMs" | "volume" | "muted" | "error" | "ad">;

const NO_LINES: readonly LyricLine[] = [];
const NO_TRACKS: readonly Track[] = [];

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

function saveMiniSound(sound: SoundPref) {
  send(invoke("mini_sound", { sound }));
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
  hasNext: boolean;
  player: Player;
  previous: () => void;
  next: () => void;
  jumpTo: (videoId: string, index?: number) => void;
  exitMini: () => void;
  refresh: () => void;
};

/**
 * 투명 미니 플레이어 창 전용 상태 훅.
 * - Rust 오디오 엔진(`player:changed`)을 직접 구독해 메인 창이 숨김·절전(TrySuspend) 상태여도 진행 막대와 실시간 가사를 유지한다.
 * - 미니와 목록은 메인과 프로필이 다르다. 큐는 전환 때 한 번 읽고 변경분은 Rust에서 받는다.
 */
export function useMiniPlayerState(kind: "player" | "queue"): MiniPlayerController {
  const [queue, setQueue] = useState<Queue | null>(() => isTauri() ? null : readStoredQueue());
  const [song, setSong] = useState<MiniSong | null>(null);
  const [view, setView] = useState<View>(() => viewOf(IDLE_PLAYER));
  const stateRef = useRef<PlayerState>(IDLE_PLAYER);
  const queueRef = useRef<Queue | null>(queue);
  const pendingQueue = useRef<Promise<Queue | null> | null>(null);
  const songRef = useRef<MiniSong | null>(null);
  const songWatcherRef = useRef<MiniSongWatcher | null>(null);
  const pendingLoginRef = useRef<string | null>(null);
  const anchorRef = useRef({ posMs: 0, perfMs: 0 });
  const syncAnchorRef = useRef({ posMs: 0, perfMs: 0 });
  const pendingSeekRef = useRef<PendingSeek | null>(null);
  const { viewSoundRef, flushSoundSave, commitSoundPref } = useSoundPersistence(view, saveMiniSound);
  const airplayActiveRef = useRef(false);
  const [clockVersion, setClockVersion] = useState(0);
  const bumpClock = useCallback(() => setClockVersion((v) => v + 1), []);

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

  const applyQueue = useCallback((next: Queue | null) => {
    pendingQueue.current = null;
    queueRef.current = next;
    setQueue((prev) => (sameQueue(prev, next) ? prev : next));
  }, []);

  const refreshQueue = useCallback(() => {
    if (!isTauri()) return;
    // A newer push or a new session wins over a late snapshot.
    const request = invoke<Queue | null>("mini_tracks");
    pendingQueue.current = request;
    void request.then((tracks) => {
      if (pendingQueue.current === request) applyQueue(tracks);
    });
  }, [applyQueue]);

  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    const listening = listen<Queue | null>("mini:tracks", ({ payload }) => {
      if (active) applyQueue(payload);
    });
    void listening.then(() => { if (active) refreshQueue(); });
    return () => {
      active = false;
      pendingQueue.current = null;
      void listening.then((stop) => stop());
    };
  }, [applyQueue, refreshQueue]);

  const receive = useCallback(
    (incoming: PlayerState) => {
      const prev = stateRef.current;
      const trackChanged = incoming.videoId !== prev.videoId;
      if (trackChanged || incoming.status === "ended" || incoming.status === "error") {
        pendingSeekRef.current = null;
      }
      let normalized = incoming;
      if (incoming.durationMs === 0 && incoming.videoId) {
        const saved = positionStore.read();
        const curQueue = queueRef.current;
        const matchedTrack =
          curQueue?.tracks[curQueue.index]?.videoId === incoming.videoId
            ? curQueue.tracks[curQueue.index]
            : curQueue?.tracks.find((t) => t.videoId === incoming.videoId) ?? null;
        const songHintMs =
          songRef.current?.videoId === incoming.videoId && (songRef.current.info?.durationSec ?? 0) > 0
            ? (songRef.current.info?.durationSec ?? 0) * 1000
            : 0;
        const trackHintMs = (matchedTrack?.durationSec ?? 0) > 0 ? (matchedTrack?.durationSec ?? 0) * 1000 : 0;
        const hint =
          saved && saved.videoId === incoming.videoId && saved.durationMs > 0
            ? saved.durationMs
            : prev.videoId === incoming.videoId && prev.durationMs > 0
              ? prev.durationMs
              : songHintMs > 0
                ? songHintMs
                : trackHintMs;
        const restoredDur = resolveRestoredDurationMs(incoming.durationMs, incoming.status, hint);
        if (restoredDur !== incoming.durationMs) {
          normalized = { ...incoming, durationMs: restoredDur };
        }
      }

      stateRef.current = normalized;
      const nowPerf = performance.now();
      const transit = normalized.status === "playing" && normalized.at > 0 ? Math.max(0, Date.now() - normalized.at) : 0;
      const rawIncomingPos = normalized.positionMs + transit;
      const settled = settleIncomingPosition(rawIncomingPos, pendingSeekRef.current, nowPerf);
      pendingSeekRef.current = settled.nextPending;
      const incomingPos = settled.posMs;
      if (!settled.held) {
        anchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
      }

      if (trackChanged || normalized.status !== prev.status || normalized.durationMs !== prev.durationMs) {
        if (!settled.held) {
          syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
        }
        bumpClock();
      } else if (!settled.held && normalized.status === "playing") {
        const expected = syncAnchorRef.current.posMs + Math.max(0, nowPerf - syncAnchorRef.current.perfMs);
        if (Math.abs(incomingPos - expected) > DRIFT_RESYNC_MS) {
          syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
          bumpClock();
        }
      } else if (!settled.held && Math.abs(incomingPos - syncAnchorRef.current.posMs) > 50) {
        syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
        bumpClock();
      }

      viewSoundRef.current = { volume: normalized.volume, muted: normalized.muted };
      setView((current) => {
        const next = viewOf(normalized);
        return sameView(current, next) ? current : next;
      });
    },
    [bumpClock, viewSoundRef],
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
      if (event.key === MINI_LYRICS_VERSION_KEY && kind === "player" && !document.hidden) {
        void songWatcherRef.current?.refresh();
      }
    };
    const onVisibilityChange = () => {
      if (!document.hidden) void songWatcherRef.current?.refresh();
    };
    window.addEventListener("storage", onStorage);
    document.addEventListener("visibilitychange", onVisibilityChange);

    return () => {
      stopPlayer();
      stopAirPlay();
      window.removeEventListener("storage", onStorage);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [kind, receive]);

  useEffect(() => {
    if (kind === "player") return listenForQueueLogin(() => stateRef.current);
  }, [kind]);

  const queueTrack = queue ? (queue.tracks[queue.index] ?? null) : null;
  const activeVideoId = view.videoId ?? queueTrack?.videoId ?? null;

  useEffect(() => {
    if (!activeVideoId) return;
    const watcher = watchMiniSong(activeVideoId, kind === "player", (nextSong) => {
      songRef.current = nextSong;
      setSong(nextSong);
      const hintMs = (nextSong.info?.durationSec ?? 0) * 1000;
      const cur = stateRef.current;
      if (hintMs > 0 && cur.videoId === activeVideoId && cur.durationMs === 0) {
        const resolved = resolveRestoredDurationMs(cur.durationMs, cur.status, hintMs);
        if (resolved > 0) {
          const updated = { ...cur, durationMs: resolved };
          stateRef.current = updated;
          setView((current) => {
            const next = viewOf(updated);
            return sameView(current, next) ? current : next;
          });
          bumpClock();
        }
      }
    });
    songWatcherRef.current = watcher;
    void watcher.refresh();
    return () => {
      watcher.stop();
      songWatcherRef.current = null;
    };
  }, [activeVideoId, bumpClock, kind]);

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
    return readInterpolatedMs(state.status, state.durationMs, anchorRef.current, performance.now());
  }, []);

  const readSound = useCallback(() => viewSoundRef.current, [viewSoundRef]);

  const togglePlay = useCallback(() => {
    if (stateRef.current.error === "account") {
      const id = stateRef.current.videoId;
      if (!id || pendingLoginRef.current === id) return;
      pendingLoginRef.current = id;
      const login = kind === "queue" ? requestQueueLogin(id) : api.connectForPlayback();
      void login.catch(() => {
        if (stateRef.current.videoId !== id || stateRef.current.error !== "account") return;
        if (kind === "queue") showToast(playbackMessages.loginFailed, "error");
        else setView((current) => ({ ...current, error: "loginFailed" }));
      }).finally(() => {
        if (pendingLoginRef.current === id) pendingLoginRef.current = null;
      });
      return;
    }
    const playingNow = isPlaying(stateRef.current.status);
    send(playingNow ? api.pause() : api.play());
  }, [kind]);

  const seek = useCallback(
    (ms: number) => {
      const { durationMs } = stateRef.current;
      const target = clampSeekTarget(ms, durationMs);
      if (target === null) return;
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
      const clamped = clampVolume(next);
      if (clamped === null) return;
      const muted = clamped > 0 ? false : viewSoundRef.current.muted;
      viewSoundRef.current = { volume: clamped, muted };
      if (!airplayActiveRef.current) {
        commitSoundPref({ volume: clamped, muted }, false);
      }
      setView((current) => (current.volume === clamped && current.muted === muted ? current : { ...current, volume: clamped, muted }));
      send(api.setVolume(clamped));
    },
    [commitSoundPref, viewSoundRef],
  );

  const toggleMute = useCallback(() => {
    const next = !viewSoundRef.current.muted;
    viewSoundRef.current = { volume: viewSoundRef.current.volume, muted: next };
    if (!airplayActiveRef.current) {
      commitSoundPref({ volume: viewSoundRef.current.volume, muted: next }, true);
    }
    setView((current) => (current.muted === next ? current : { ...current, muted: next }));
    send(api.setMuted(next));
  }, [commitSoundPref, viewSoundRef]);

  const previous = useCallback(() => {
    send(api.triggerPlayerKey("previous"));
  }, []);

  const next = useCallback(() => {
    send(api.triggerPlayerKey("next"));
  }, []);

  const jumpTo = useCallback(
    (videoId: string, index?: number) => {
      if (videoId === stateRef.current.videoId && index === queueRef.current?.index) {
        togglePlay();
        return;
      }
      send(api.jumpToTrack(videoId, index));
    },
    [togglePlay],
  );

  const exitMini = useCallback(() => {
    flushSoundSave();
    send(api.setWindowMiniMode(false, prefersReducedMotion()));
  }, [flushSoundSave]);

  const refresh = useCallback(() => {
    refreshQueue();
    void songWatcherRef.current?.refresh(true);
    api.playerState().then(receive, () => {});
  }, [receive, refreshQueue]);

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
  const hasNext = (currentIndex >= 0 && currentIndex < count - 1) || upcoming.length > 0;
  const title = activeSong?.title || track?.title || "";
  const artist = activeSong?.artist || track?.artist || "";
  const lines = activeSong?.lines ?? NO_LINES;

  return {
    track,
    tracks,
    currentIndex,
    upcoming,
    title,
    artist,
    lines,
    alone,
    hasNext,
    player,
    previous,
    next,
    jumpTo,
    exitMini,
    refresh,
  };
}
