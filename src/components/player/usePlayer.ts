import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { isAirPlayVolumeActive } from "@/lib/airplay";
import { api } from "@/lib/api";
import { createLocalStore, readJson } from "@/lib/localStore";
import { IDLE_PLAYER, isPlaying, type PlayerState } from "@/lib/player";
import { isEndOfTrackSleep } from "@/lib/sleepTimer";
import { isVideoId } from "@/lib/youtube";

/**
 * Rust 오디오 엔진이 자연 크로스페이드로 이미 다음 곡(Deck B)을 재생하기 시작했을 때 기록한다.
 * 직후 `videoId` prop이 그 곡으로 바뀌어도 `api.loadTrack`을 다시 호출하지 않고, 이미 재생 중인 Deck B에
 * 그대로 합류한다(수동 곡 넘김은 이 표시가 지워지므로 기존처럼 즉시 `api.loadTrack`으로 전환된다).
 */
let crossfadedVideoId: string | null = null;

export function markCrossfadedTrack(videoId: string): void {
  crossfadedVideoId = videoId;
}

export function clearCrossfadedTrack(): void {
  crossfadedVideoId = null;
}

/** 재생/일시정지가 바뀐 순간. id가 바뀔 때마다 새 효과로 그린다. */
export type PlayFlash = { id: number; action: "play" | "pause" };

export type Player = {
  playing: boolean;
  /** 재생 시각이 실제로 흐르고 있는지(loading·buffering은 제외). GPU 진행 막대·시계 구동 기준이다. */
  advancing: boolean;
  /** 탐색·곡 변경·큰 드리프트 보정이 일어날 때마다 증가한다. GPU 진행 막대(WAAPI)와 시계 구독자를 즉시 재동기화한다. */
  clockVersion: number;
  /** 방금 재생/일시정지가 바뀌었으면 그 동작. 효과가 끝나면 clearFlash로 지운다. */
  flash: PlayFlash | null;
  clearFlash: () => void;
  durationMs: number;
  volume: number;
  muted: boolean;
  error: string | null;
  /** YouTube Music이 광고를 틀고 있다(Premium이 아닌 계정). */
  ad: boolean;
  readMs: () => number;
  /** 현재 음량·음소거를 렌더 구독 없이 즉시 읽는다(키보드 단축키·휠 핸들러용). */
  readSound: () => { volume: number; muted: boolean };
  togglePlay: () => void;
  seek: (ms: number) => void;
  setVolume: (volume: number) => void;
  toggleMute: () => void;
};

type Options = {
  /** 끝까지 재생하면 처음부터 다시 재생한다. */
  loop: boolean;
  /** 반복하지 않는 곡이 끝까지 재생됐을 때 한 번 부른다(다음 곡으로 넘기기). */
  onEnded: () => void;
  /** 바뀌면 지금 곡의 재생을 시작한다(멈춰 있으면 이어서, 끝났으면 처음부터). 재생 중이면 아무 일도 없다. */
  playRequest: number;
  /** 첫 곡을 바로 재생할지. 끄면 넣어만 두고 재생 조작을 기다린다. 그 뒤에 바뀌는 곡은 늘 바로 재생한다. */
  autoplay: boolean;
};

/** 화면을 다시 그리게 하는 상태. 재생 위치는 여기 두지 않는다(재생 중에는 초당 몇 번 바뀐다). */
type View = Pick<PlayerState, "status" | "durationMs" | "volume" | "muted" | "error" | "ad">;

/** 이동 직후 엔진이 아직 옛 위치를 알려 오는 동안, 최대 이만큼 목표 위치를 대신 돌려준다. */
const SEEK_SETTLE_MS = 1500;
/** 알려 온 위치가 목표에서 이 범위 안이면 이동이 끝난 것으로 본다. */
const SEEK_TOLERANCE_MS = 1000;
/** togglePlay로 미리 그린 효과와 뒤따르는 상태 변화를 같은 동작으로 볼 시간 */
const FLASH_MATCH_MS = 2000;
/** 엔진 하트비트와 GPU 진행 막대 기준점의 오차가 이 값을 넘으면 진행 막대를 즉시 재동기화한다(ms). */
const DRIFT_RESYNC_MS = 350;
/** 재생 중 마지막 재생 위치를 저장하는 최소 간격(ms) */
const POSITION_SAVE_INTERVAL_MS = 5000;
/** 앱 재실행 시 이 값 이상 들었던 곡만 이어 듣기 위치로 복원한다(ms) */
const MIN_RESTORE_MS = 3000;
/** 곡 종료 직전(5초 이내)은 이어 듣기 대신 처음부터 재생한다(ms) */
const END_GUARD_MS = 5000;
/** 음량 막대를 드래그하는 동안 동기 localStorage 쓰기를 몰아서 적는 지연(ms) */
const SOUND_SAVE_DEBOUNCE_MS = 150;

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

/** 마지막으로 저장한 재생 위치 키. 같은 값으로 localStorage에 거듭 쓰지 않는다. */
let lastSavedPositionKey: string | null | undefined;

function clearPlaybackPosition(): void {
  if (lastSavedPositionKey === null) return;
  lastSavedPositionKey = null;
  positionStore.write(null);
}

function savePlaybackPosition(videoId: string, posMs: number, durationMs: number): void {
  if (!isVideoId(videoId)) return;
  if (posMs < MIN_RESTORE_MS || (durationMs > 0 && durationMs - posMs < END_GUARD_MS)) {
    clearPlaybackPosition();
    return;
  }
  const roundedPos = Math.round(posMs);
  const roundedDur = Math.round(durationMs);
  const key = `${videoId}:${roundedPos}:${roundedDur}`;
  if (lastSavedPositionKey === key) return;
  lastSavedPositionKey = key;
  positionStore.write({ videoId, positionMs: roundedPos, durationMs: roundedDur });
}

/**
 * 사용자가 정한 음량과 음소거. 오디오 엔진은 켤 때마다 기본 음량(100)으로 시작하므로,
 * 이 기기에 적어 두었다가 패널이 뜰 때 엔진에 다시 넣는다. 사용자가 바꿀 때만 적는다(엔진이 알려 오는 값은 적지 않는다).
 */
const soundStore = createLocalStore<Pick<PlayerState, "volume" | "muted">>("lyrics-player:sound", (raw) => {
  const stored = readJson(raw);
  const { volume, muted } = typeof stored === "object" && stored !== null ? (stored as Record<string, unknown>) : {};
  return {
    volume: typeof volume === "number" && Number.isInteger(volume) && volume >= 0 && volume <= 100 ? volume : IDLE_PLAYER.volume,
    muted: typeof muted === "boolean" ? muted : IDLE_PLAYER.muted,
  };
});

function viewOf(state: PlayerState): View {
  return { status: state.status, durationMs: state.durationMs, volume: state.volume, muted: state.muted, error: state.error, ad: state.ad };
}

function sameView(a: View, b: View): boolean {
  return (
    a.status === b.status &&
    a.durationMs === b.durationMs &&
    a.volume === b.volume &&
    a.muted === b.muted &&
    a.error === b.error &&
    a.ad === b.ad
  );
}

/** 요청이 거절돼도(앱이 닫히는 중 등) 할 일이 없다. 재생 상태는 엔진이 따로 알려 온다. */
function send(request: Promise<unknown>): void {
  request.catch(() => {});
}

/**
 * Rust 네이티브 오디오 재생 엔진에 곡을 넣고 조종한다. 엔진은 앱에 하나뿐이고, 이 훅도 한 곳(재생 패널)에서만 쓴다.
 * 소리는 엔진이 내므로 화면에는 플레이어 요소가 없다.
 */
export function usePlayer(videoId: string, { loop, onEnded, playRequest, autoplay }: Options): Player {
  const videoIdRef = useRef(videoId);
  const loopRef = useRef(loop);
  const onEndedRef = useRef(onEnded);
  /** 이번 재생의 끝을 이미 처리했는지. 끝났다는 상태가 거듭 와도 다음 곡으로 한 번만 넘어가게 한다. */
  const endHandledRef = useRef(false);
  /** 엔진이 마지막으로 알려 온 상태. 재생 위치는 여기서 읽는다. */
  const stateRef = useRef<PlayerState>(IDLE_PLAYER);
  /** 크로스페이드 직전·직후에 앞질러 도착한 새 곡의 상태를 임시 보관해 즉시 반영한다. */
  const pendingStateRef = useRef<PlayerState | null>(null);
  /**
   * 120Hz+ 보간용 단조 시계 기준점(performance.now). Date.now()의 1ms 해상도·시계 흔들림 없이
   * 엔진 하트비트 사이를 서브밀리초 정밀도로 부드럽게 잇는다.
   */
  const anchorRef = useRef({ posMs: 0, perfMs: 0 });
  /** 마지막으로 GPU 진행 막대(WAAPI)를 재동기화한 기준점. 누적 오차가 DRIFT_RESYNC_MS를 넘을 때만 재동기화한다. */
  const syncAnchorRef = useRef({ posMs: 0, perfMs: 0 });
  const [clockVersion, setClockVersion] = useState(0);
  const bumpClock = useCallback(() => setClockVersion((value) => value + 1), []);
  const pendingSeekRef = useRef<{ ms: number; until: number } | null>(null);
  const lastSavedPerfRef = useRef(0);
  const restoredDurationRef = useRef<{ videoId: string; durationMs: number } | null>(null);
  const [view, setView] = useState<View>(() => ({ ...viewOf(IDLE_PLAYER), ...soundStore.read() }));
  const viewRef = useRef<View>(view);
  useLayoutEffect(() => {
    viewRef.current = view;
  }, [view]);
  /** 사용자가 정한 음량·음소거의 메모리 캐시. 드래그·토글마다 localStorage를 동기 읽기/파싱하지 않는다. */
  const soundPrefRef = useRef<Pick<PlayerState, "volume" | "muted">>({ volume: view.volume, muted: view.muted });
  /** 화면(view)과 동일한 최신 음량·음소거. readSound()로 구독 없이 즉시 읽는다. */
  const viewSoundRef = useRef<Pick<PlayerState, "volume" | "muted">>({ volume: view.volume, muted: view.muted });
  const soundSaveTimerRef = useRef<number | undefined>(undefined);
  const soundDirtyRef = useRef(false);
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
  const [flash, setFlash] = useState<PlayFlash | null>(null);
  const flashIdRef = useRef(0);
  /** 마지막으로 머문 재생·일시정지 상태. 시작 전·끝난 뒤는 null이라 자동 재생·반복 재시작은 효과를 띄우지 않는다. */
  const stableRef = useRef<"playing" | "paused" | null>(null);
  /** togglePlay가 이미 효과를 띄운 동작. 뒤따르는 상태 변화에서 한 번 더 띄우지 않는다. */
  const pendingFlashRef = useRef<{ action: PlayFlash["action"]; until: number } | null>(null);

  // 곡이 바뀌면 앞 곡의 상태(길이, 오류 등)를 쓰지 않도록 그린 직후 처음 상태로 돌린다. 음량은 곡과 상관없이 이어진다.
  // 자연 크로스페이드로 전환된 곡은 Rust Deck B가 이미 재생 중이므로 "loading" 깜박임 없이 바로 "playing"으로 잇는다.
  const [loadedVideoId, setLoadedVideoId] = useState(videoId);
  if (loadedVideoId !== videoId) {
    setLoadedVideoId(videoId);
    if (crossfadedVideoId === videoId) {
      setView({ ...view, status: "playing", durationMs: 0, error: null, ad: false });
    } else {
      setView({ ...view, status: "loading", durationMs: 0, error: null, ad: false });
    }
    setClockVersion((value) => value + 1);
  }

  useEffect(() => {
    loopRef.current = loop;
    onEndedRef.current = onEnded;
  }, [loop, onEnded]);

  const showFlash = useCallback((action: PlayFlash["action"]) => {
    flashIdRef.current += 1;
    setFlash({ id: flashIdRef.current, action });
  }, []);

  /**
   * 엔진이 알려 온 상태를 받는다. 재생↔일시정지가 바뀌면 효과를 띄운다(미디어 키처럼 엔진이 직접 받은 조작도 잡는다).
   * 버퍼링은 재생·일시정지 어느 쪽으로도 보지 않아 일시정지 중 이동은 효과가 없다.
   */
  const receive = useCallback(
    (state: PlayerState) => {
      // 곡을 바꾼 직후에는 앞 곡의 상태가 아직 올 수 있고, 크로스페이드 직후에는 새 곡의 상태가 한 틱 먼저 올 수 있다.
      if (state.videoId !== videoIdRef.current) {
        if (state.videoId) pendingStateRef.current = state;
        return;
      }
      if (pendingStateRef.current?.videoId === state.videoId) {
        pendingStateRef.current = null;
      }
      const prevStatus = stateRef.current.status;
      const prevDuration = stateRef.current.durationMs;
      const restoredDur =
        state.durationMs === 0 &&
        state.status === "paused" &&
        restoredDurationRef.current?.videoId === state.videoId
          ? restoredDurationRef.current.durationMs
          : state.durationMs;
      const normalizedState = restoredDur !== state.durationMs ? { ...state, durationMs: restoredDur } : state;
      if (state.durationMs > 0 && restoredDurationRef.current?.videoId === state.videoId) {
        restoredDurationRef.current = null;
      }
      stateRef.current = normalizedState;
      const nowPerf = performance.now();
      const transit = normalizedState.status === "playing" && normalizedState.at > 0 ? Math.max(0, Date.now() - normalizedState.at) : 0;
      const incomingPos = normalizedState.positionMs + transit;
      anchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
      if (normalizedState.status !== prevStatus || normalizedState.durationMs !== prevDuration) {
        syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
        bumpClock();
      } else if (normalizedState.status === "playing") {
        const expected = syncAnchorRef.current.posMs + Math.max(0, nowPerf - syncAnchorRef.current.perfMs);
        if (Math.abs(incomingPos - expected) > DRIFT_RESYNC_MS) {
          syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
          bumpClock();
        }
      } else if (Math.abs(incomingPos - syncAnchorRef.current.posMs) > 50) {
        syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
        bumpClock();
      }
      if (normalizedState.status === "playing") {
        if (nowPerf - lastSavedPerfRef.current >= POSITION_SAVE_INTERVAL_MS) {
          lastSavedPerfRef.current = nowPerf;
          savePlaybackPosition(normalizedState.videoId ?? "", incomingPos, normalizedState.durationMs);
        }
      } else if (normalizedState.status === "paused") {
        lastSavedPerfRef.current = nowPerf;
        savePlaybackPosition(normalizedState.videoId ?? "", incomingPos, normalizedState.durationMs);
      } else if (normalizedState.status === "ended") {
        clearPlaybackPosition();
      }
      if (
        viewSoundRef.current.volume !== normalizedState.volume ||
        viewSoundRef.current.muted !== normalizedState.muted
      ) {
        viewSoundRef.current = { volume: normalizedState.volume, muted: normalizedState.muted };
      }
      const prevView = viewRef.current;
      if (
        prevView.status !== normalizedState.status ||
        prevView.durationMs !== normalizedState.durationMs ||
        prevView.volume !== normalizedState.volume ||
        prevView.muted !== normalizedState.muted ||
        prevView.error !== normalizedState.error ||
        prevView.ad !== normalizedState.ad
      ) {
        const nextView = viewOf(normalizedState);
        viewRef.current = nextView;
        setView((current) => (sameView(current, nextView) ? current : nextView));
      }

      const { status } = state;
      if (status === "playing" || status === "paused") {
        const previous = stableRef.current;
        stableRef.current = status;
        const pending = pendingFlashRef.current;
        pendingFlashRef.current = null;
        const action = status === "playing" ? "play" : "pause";
        const shown = pending?.action === action && performance.now() < pending.until;
        if (previous !== null && previous !== status && !shown) showFlash(action);
      } else if (status !== "buffering") {
        stableRef.current = null;
      }

      if (status === "playing" || status === "loading") endHandledRef.current = false;
      if (status !== "ended" || endHandledRef.current) return;
      endHandledRef.current = true;
      if (loopRef.current && !isEndOfTrackSleep()) {
        send(api.seek(0));
        send(api.play());
      } else {
        onEndedRef.current();
      }
    },
    [showFlash, bumpClock],
  );

  useEffect(() => {
    let notified = false;
    const stop = api.onPlayerState((state) => {
      notified = true;
      receive(state);
    });
    // Sync current engine state after subscribing so fast transitions emitted while
    // Tauri's async event listener was registering (e.g. initial load or immediate error)
    // are never missed.
    api.playerState().then(
      (state) => {
        if (!notified) receive(state);
      },
      () => {},
    );
    return stop;
  }, [receive]);

  // 패널이 사라지면(현재 재생목록을 비웠다) 소리도 멈춘다.
  useEffect(() => () => send(api.pause()), []);

  // 저장해 둔 음량·음소거를 엔진에 넣는다. 곡을 넣기(아래) 전에 넣어, 곡을 넣었다는 알림이 기본 음량을 싣고 와 막대가 튀지 않게 한다.
  // 오디오 품질·크로스페이드·평준화·EQ·AirPlay 지연은 앱 시작 시 NowPlayingProvider가 한 번 동기화한다.
  useLayoutEffect(() => {
    const { volume, muted } = soundPrefRef.current;
    send(api.setVolume(volume));
    send(api.setMuted(muted));
  }, []);

  // 곡이 바뀌면 엔진에 넣는다. 화면을 그리기 전에 넣어야 재생 시계가 새 곡의 가사에 앞 곡의 위치를 한 프레임이라도 넘기지 않는다
  // (stateRef를 여기서 비운다). 자연 크로스페이드로 전환된 곡은 Rust Deck B가 이미 재생 중이므로 api.loadTrack을 건너뛴다.
  const loadRef = useRef<{ id: string; play: boolean; crossfaded: boolean; startMs: number; restoredDurationMs: number } | null>(null);
  const autoplayRef = useRef(autoplay);
  useLayoutEffect(() => {
    // StrictMode가 같은 effect를 다시 실행해도 처음 정한 자동 재생·크로스페이드·복원 위치는 바꾸지 않는다.
    if (loadRef.current?.id !== videoId) {
      const firstLoad = loadRef.current === null;
      const crossfaded = crossfadedVideoId === videoId;
      if (crossfaded) crossfadedVideoId = null;
      const play = firstLoad ? autoplayRef.current : true;
      let startMs = 0;
      let restoredDurationMs = 0;
      if (firstLoad && !play && !crossfaded) {
        const saved = positionStore.read();
        if (saved && saved.videoId === videoId && saved.positionMs >= MIN_RESTORE_MS) {
          startMs = saved.positionMs;
          restoredDurationMs = saved.durationMs > saved.positionMs ? saved.durationMs : 0;
        }
      } else if (!firstLoad) {
        clearPlaybackPosition();
      }
      loadRef.current = { id: videoId, play, crossfaded, startMs, restoredDurationMs };
    }
    const { play, crossfaded, startMs, restoredDurationMs } = loadRef.current;
    restoredDurationRef.current = restoredDurationMs > 0 ? { videoId, durationMs: restoredDurationMs } : null;
    videoIdRef.current = videoId;
    const nowPerf = performance.now();
    stateRef.current = {
      ...stateRef.current,
      videoId,
      status: crossfaded ? "playing" : play ? "loading" : "paused",
      positionMs: startMs,
      at: Date.now(),
      durationMs: restoredDurationMs,
    };
    anchorRef.current = { posMs: startMs, perfMs: nowPerf };
    syncAnchorRef.current = { posMs: startMs, perfMs: nowPerf };
    if (startMs > 0 || restoredDurationMs > 0) {
      viewRef.current = { ...viewRef.current, status: "paused", durationMs: restoredDurationMs };
      setView((current) => ({ ...current, status: "paused", durationMs: restoredDurationMs }));
      bumpClock();
    }
    pendingSeekRef.current = null;
    pendingFlashRef.current = null;
    stableRef.current = crossfaded ? "playing" : null;
    endHandledRef.current = false;

    if (crossfaded) {
      const buffered = pendingStateRef.current;
      if (buffered?.videoId === videoId) {
        pendingStateRef.current = null;
        receive(buffered);
      }
      api.playerState().then(
        (state) => receive(state),
        () => {},
      );
      return;
    }

    api.loadTrack(videoId, play, startMs > 0 ? startMs : undefined).catch((error: unknown) => {
      if (videoIdRef.current !== videoId) return;
      const message = error instanceof Error ? error.message : "재생할 수 없습니다.";
      viewRef.current = { ...viewRef.current, status: "error", error: message };
      setView((current) => ({ ...current, status: "error", error: message }));
    });
  }, [videoId, receive, bumpClock]);

  const playRequestRef = useRef(playRequest);
  useEffect(() => {
    if (playRequestRef.current === playRequest) return;
    playRequestRef.current = playRequest;
    send(api.play());
  }, [playRequest]);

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

  const togglePlay = useCallback(() => {
    // 상태 변화가 엔진에서 돌아오기 전에 효과부터 띄워 누른 즉시 반응하게 한다.
    const action = isPlaying(stateRef.current.status) ? "pause" : "play";
    pendingFlashRef.current = { action, until: performance.now() + FLASH_MATCH_MS };
    showFlash(action);
    send(action === "pause" ? api.pause() : api.play());
  }, [showFlash]);

  const clearFlash = useCallback(() => setFlash(null), []);

  const seek = useCallback(
    (ms: number) => {
      const { durationMs } = stateRef.current;
      const target = Math.max(0, durationMs > 0 ? Math.min(ms, durationMs) : ms);
      const nowPerf = performance.now();
      pendingSeekRef.current = { ms: target, until: nowPerf + SEEK_SETTLE_MS };
      anchorRef.current = { posMs: target, perfMs: nowPerf };
      syncAnchorRef.current = { posMs: target, perfMs: nowPerf };
      lastSavedPerfRef.current = nowPerf;
      savePlaybackPosition(videoIdRef.current, target, durationMs);
      bumpClock();
      send(api.seek(target));
    },
    [bumpClock],
  );

  // 창이 닫히거나 숨겨질 때 현재 재생 위치와 미저장 음량을 즉시 저장해 다음 실행 시 이어 들을 수 있게 한다.
  useEffect(() => {
    const flush = () => {
      flushSoundSave();
      savePlaybackPosition(videoIdRef.current, readMs(), stateRef.current.durationMs);
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") flush();
    };
    window.addEventListener("beforeunload", flush);
    window.addEventListener("pagehide", flush);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      flush();
      window.removeEventListener("beforeunload", flush);
      window.removeEventListener("pagehide", flush);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [readMs, flushSoundSave]);

  const readSound = useCallback(() => viewSoundRef.current, []);

  // 음량과 음소거는 엔진의 답을 기다리지 않고 바로 그린다(막대를 끄는 동안 값이 되돌아가 보이지 않게).
  // AirPlay 연결 중에는 기기(HomePod) 자체 볼륨을 제어하므로 로컬 PC 기본 음량(soundStore)을 덮어쓰지 않는다.
  const setVolume = useCallback(
    (next: number) => {
      const muted = next > 0 ? false : viewSoundRef.current.muted;
      viewSoundRef.current = { volume: next, muted };
      if (!isAirPlayVolumeActive()) {
        soundPrefRef.current = { volume: next, muted };
        scheduleSoundSave();
      }
      viewRef.current = { ...viewRef.current, volume: next, muted };
      setView((current) => (current.volume === next && current.muted === muted ? current : { ...current, volume: next, muted }));
      send(api.setVolume(next));
    },
    [scheduleSoundSave],
  );

  const toggleMute = useCallback(() => {
    const next = !viewSoundRef.current.muted;
    viewSoundRef.current = { volume: viewSoundRef.current.volume, muted: next };
    if (!isAirPlayVolumeActive()) {
      soundPrefRef.current = { volume: soundPrefRef.current.volume, muted: next };
      soundDirtyRef.current = true;
      flushSoundSave();
    }
    viewRef.current = { ...viewRef.current, muted: next };
    setView((current) => (current.muted === next ? current : { ...current, muted: next }));
    send(api.setMuted(next));
  }, [flushSoundSave]);

  const playing = isPlaying(view.status);
  const advancing = view.status === "playing";
  return useMemo(
    () => ({
      playing,
      advancing,
      clockVersion,
      flash,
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
      flash,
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
}
