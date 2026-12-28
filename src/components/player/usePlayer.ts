import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { isAirPlayVolumeActive } from "@/lib/airplay";
import { api } from "@/lib/api";
import { livePlayback } from "@/lib/backgroundPlayback";
import { showToast } from "@/lib/toast";
import { IDLE_PLAYER, isPlaying, type PlayerState } from "@/lib/player";
import {
  clampSeekTarget,
  clampVolume,
  clearPlaybackPosition,
  DRIFT_RESYNC_MS,
  POSITION_SAVE_INTERVAL_MS,
  positionStore,
  readInterpolatedMs,
  resolveInitialRestore,
  resolveRestoredDurationMs,
  savePlaybackPosition,
  SEEK_SETTLE_MS,
  sendPlayerCommand as send,
  settleIncomingPosition,
  soundStore,
  useSoundPersistence,
  type PendingSeek,
} from "@/lib/playerStores";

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
  /** 재생 시각이 실제로 흐르고 있는지(loading·buffering은 제외). 진행 막대·시계 구동 기준이다. */
  advancing: boolean;
  /** 탐색·곡 변경·큰 드리프트 보정 때 증가한다. 진행 막대와 가사 등 시계 구독자를 즉시 동기화한다. */
  clockVersion: number;
  /** 방금 재생/일시정지가 바뀌었으면 그 동작. 효과가 끝나면 clearFlash로 지운다. */
  flash: PlayFlash | null;
  clearFlash: () => void;
  durationMs: number;
  volume: number;
  muted: boolean;
  error: PlayerState["error"];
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
  /** null이면 마지막 곡의 자연 종료를 다음 페이지가 도착할 때까지 보류한다. */
  onEnded: (() => void) | null;
  /** 바뀌면 지금 곡의 재생을 시작한다(멈춰 있으면 이어서, 끝났으면 처음부터). 재생 중이면 아무 일도 없다. */
  playRequest: number;
  /** 첫 곡을 바로 재생할지. 끄면 넣어만 두고 재생 조작을 기다린다. 그 뒤에 바뀌는 곡은 늘 바로 재생한다. */
  autoplay: boolean;
  /** 저장된 곡 길이가 없을 때 이어 듣기 복원 진행 막대에 쓸 곡 길이 힌트(ms). */
  fallbackDurationMs?: number;
};

/** 화면을 다시 그리게 하는 상태. 재생 위치는 여기 두지 않는다(재생 중에는 초당 몇 번 바뀐다). */
type View = Pick<PlayerState, "status" | "durationMs" | "volume" | "muted" | "error" | "ad">;

/** togglePlay로 미리 그린 효과와 뒤따르는 상태 변화를 같은 동작으로 볼 시간 */
const FLASH_MATCH_MS = 2000;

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

/**
 * Rust 네이티브 오디오 재생 엔진에 곡을 넣고 조종한다. 엔진은 앱에 하나뿐이고, 이 훅도 한 곳(재생 패널)에서만 쓴다.
 * 소리는 엔진이 내므로 화면에는 플레이어 요소가 없다.
 */
export function usePlayer(
  videoId: string,
  { loop, onEnded, playRequest, autoplay, fallbackDurationMs = 0 }: Options,
): Player {
  const videoIdRef = useRef(videoId);
  const [joining] = useState(() => livePlayback()?.player);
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
  /** 시계 구독자를 마지막으로 동기화한 기준점. 누적 오차가 DRIFT_RESYNC_MS를 넘으면 다시 맞춘다. */
  const syncAnchorRef = useRef({ posMs: 0, perfMs: 0 });
  const [clockVersion, setClockVersion] = useState(0);
  const bumpClock = useCallback(() => setClockVersion((value) => value + 1), []);
  const pendingSeekRef = useRef<PendingSeek | null>(null);
  const lastSavedPerfRef = useRef(0);
  const restoredDurationRef = useRef<{ videoId: string; durationMs: number } | null>(null);
  const [view, setView] = useState<View>(() => joining ? viewOf(joining) : { ...viewOf(IDLE_PLAYER), ...soundStore.read() });
  const viewRef = useRef<View>(view);
  useLayoutEffect(() => {
    viewRef.current = view;
  }, [view]);
  const { soundPrefRef, viewSoundRef, flushSoundSave, commitSoundPref } = useSoundPersistence(view);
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

  const playRequestRef = useRef(playRequest);
  useLayoutEffect(() => {
    if (playRequestRef.current === playRequest) return;
    playRequestRef.current = playRequest;
    // 같은 영상의 다른 항목을 직접 고르면 이전 항목이 남긴 종료 이벤트를 소비하지 않는다.
    if (stateRef.current.status === "ended") endHandledRef.current = true;
    send(api.play());
  }, [playRequest]);

  // 이어받기가 끝나거나 사용자가 직접 뒤에 곡을 넣으면, 여전히 같은 곡이 끝난 상태일 때만 한 번 넘긴다.
  useEffect(() => {
    const state = stateRef.current;
    if (view.status !== "ended" || state.status !== "ended" || state.videoId !== videoId ||
        endHandledRef.current || (!loop && !onEnded)) return;
    endHandledRef.current = true;
    if (loop) {
      send(api.seek(0));
      send(api.play());
    } else {
      onEnded?.();
    }
  }, [videoId, view.status, loop, onEnded]);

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
      const prevDuration = stateRef.current.videoId === state.videoId ? stateRef.current.durationMs : 0;
      const durationFallback =
        restoredDurationRef.current?.videoId === state.videoId
          ? Math.max(restoredDurationRef.current.durationMs, prevDuration)
          : prevDuration;
      const restoredDur = resolveRestoredDurationMs(state.durationMs, state.status, durationFallback);
      const normalizedState = restoredDur !== state.durationMs ? { ...state, durationMs: restoredDur } : state;
      if (state.durationMs > 0 && restoredDurationRef.current?.videoId === state.videoId) {
        restoredDurationRef.current = null;
      }
      stateRef.current = normalizedState;
      const nowPerf = performance.now();
      const transit = normalizedState.status === "playing" && normalizedState.at > 0 ? Math.max(0, Date.now() - normalizedState.at) : 0;
      const rawIncomingPos = normalizedState.positionMs + transit;
      if (normalizedState.status === "ended" || normalizedState.status === "error") {
        pendingSeekRef.current = null;
      }
      const settled = settleIncomingPosition(rawIncomingPos, pendingSeekRef.current, nowPerf);
      pendingSeekRef.current = settled.nextPending;
      const incomingPos = settled.posMs;
      if (!settled.held) {
        anchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
      }
      if (normalizedState.status !== prevStatus || normalizedState.durationMs !== prevDuration) {
        if (!settled.held) {
          syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
        }
        bumpClock();
      } else if (!settled.held && normalizedState.status === "playing") {
        const expected = syncAnchorRef.current.posMs + Math.max(0, nowPerf - syncAnchorRef.current.perfMs);
        if (Math.abs(incomingPos - expected) > DRIFT_RESYNC_MS) {
          syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
          bumpClock();
        }
      } else if (!settled.held && Math.abs(incomingPos - syncAnchorRef.current.posMs) > 50) {
        syncAnchorRef.current = { posMs: incomingPos, perfMs: nowPerf };
        bumpClock();
      }
      if (!settled.held && normalizedState.status === "playing") {
        if (nowPerf - lastSavedPerfRef.current >= POSITION_SAVE_INTERVAL_MS) {
          lastSavedPerfRef.current = nowPerf;
          savePlaybackPosition(normalizedState.videoId ?? "", incomingPos, normalizedState.durationMs);
        }
      } else if (!settled.held && normalizedState.status === "paused") {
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
    },
    [showFlash, bumpClock, viewSoundRef],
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

  // 패널을 실제로 없앴을 때만 멈춘다. StrictMode의 복귀 직후 재마운트는 제외한다.
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      queueMicrotask(() => {
        if (!mounted.current) send(api.pause());
      });
    };
  }, []);

  // 저장해 둔 음량·음소거를 엔진에 넣는다. 곡을 넣기(아래) 전에 넣어, 곡을 넣었다는 알림이 기본 음량을 싣고 와 막대가 튀지 않게 한다.
  // 오디오 품질·크로스페이드·평준화·EQ·AirPlay 지연은 앱 시작 시 NowPlayingProvider가 한 번 동기화한다.
  useLayoutEffect(() => {
    if (joining) return;
    const { volume, muted } = soundPrefRef.current;
    send(api.setVolume(volume));
    send(api.setMuted(muted));
  }, [soundPrefRef, joining]);

  // 곡이 바뀌면 엔진에 넣는다. 화면을 그리기 전에 넣어야 재생 시계가 새 곡의 가사에 앞 곡의 위치를 한 프레임이라도 넘기지 않는다
  // (stateRef를 여기서 비운다). 자연 크로스페이드로 전환된 곡은 Rust Deck B가 이미 재생 중이므로 api.loadTrack을 건너뛴다.
  const loadRef = useRef<{ id: string; play: boolean; crossfaded: boolean; startMs: number; restoredDurationMs: number; join: boolean } | null>(null);
  const autoplayRef = useRef(autoplay);
  const fallbackDurationRef = useRef(fallbackDurationMs);
  useLayoutEffect(() => {
    // StrictMode가 같은 effect를 다시 실행해도 처음 정한 자동 재생·크로스페이드·복원 위치는 바꾸지 않는다.
    if (loadRef.current?.id !== videoId) {
      const firstLoad = loadRef.current === null;
      const crossfaded = crossfadedVideoId === videoId;
      if (crossfaded) crossfadedVideoId = null;
      const play = firstLoad ? autoplayRef.current : true;
      let startMs = 0;
      let restoredDurationMs = 0;
      const join = firstLoad && joining !== undefined;
      if (firstLoad && !play && !crossfaded && !join) {
        const restored = resolveInitialRestore(positionStore.read(), videoId, fallbackDurationRef.current);
        startMs = restored.startMs;
        restoredDurationMs = restored.durationMs;
      } else if (!firstLoad) {
        clearPlaybackPosition();
      }
      loadRef.current = { id: videoId, play, crossfaded, startMs, restoredDurationMs, join };
    }
    if (loadRef.current.join && joining) {
      receive(joining);
      return;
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

    api
      .loadTrack(
        videoId,
        play,
        startMs > 0 ? startMs : undefined,
        restoredDurationMs > 0 ? restoredDurationMs : undefined,
      )
      .catch(() => {
        if (videoIdRef.current !== videoId) return;
        viewRef.current = { ...viewRef.current, status: "error", error: "load" };
        setView((current) => ({ ...current, status: "error", error: "load" }));
      });
  }, [videoId, receive, bumpClock, joining]);

  // 앱 시작 시 저장된 재생목록에 곡 길이가 없었더라도 곡 정보(`song.info.durationSec`)가 뒤늦게 도착하면
  // 재생 전(paused/loading/buffering) 진행 막대가 `0:00 / 0:00`에 머물지 않도록 즉시 길이를 반영한다.
  useLayoutEffect(() => {
    fallbackDurationRef.current = fallbackDurationMs;
    if (!Number.isFinite(fallbackDurationMs) || fallbackDurationMs <= 0) return;
    const cur = stateRef.current;
    if (cur.videoId !== videoId || cur.durationMs > 0) return;
    const resolved = resolveRestoredDurationMs(cur.durationMs, cur.status, fallbackDurationMs);
    if (resolved <= 0) return;
    restoredDurationRef.current = { videoId, durationMs: resolved };
    stateRef.current = { ...cur, durationMs: resolved };
    if (viewRef.current.durationMs !== resolved) {
      const nextView = { ...viewRef.current, durationMs: resolved };
      viewRef.current = nextView;
      setView((current) => (sameView(current, nextView) ? current : nextView));
    }
    bumpClock();
  }, [videoId, fallbackDurationMs, bumpClock]);

  const readMs = useCallback(() => {
    const state = stateRef.current;
    return readInterpolatedMs(state.status, state.durationMs, anchorRef.current, performance.now());
  }, []);

  const togglePlay = useCallback(() => {
    if (viewRef.current.error === "account") {
      void api.connectForPlayback().catch(() => showToast("로그인 창을 열 수 없습니다."));
      return;
    }
    if (viewRef.current.error === "load") {
      void api.loadTrack(videoIdRef.current, true).catch(() => showToast("곡을 불러올 수 없습니다."));
      return;
    }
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
      const target = clampSeekTarget(ms, durationMs);
      if (target === null) return;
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

  const readSound = useCallback(() => viewSoundRef.current, [viewSoundRef]);

  // 음량과 음소거는 엔진의 답을 기다리지 않고 바로 그린다(막대를 끄는 동안 값이 되돌아가 보이지 않게).
  // AirPlay 연결 중에는 기기(HomePod) 자체 볼륨을 제어하므로 로컬 PC 기본 음량(soundStore)을 덮어쓰지 않는다.
  const setVolume = useCallback(
    (next: number) => {
      const clamped = clampVolume(next);
      if (clamped === null) return;
      const muted = clamped > 0 ? false : viewSoundRef.current.muted;
      viewSoundRef.current = { volume: clamped, muted };
      if (!isAirPlayVolumeActive()) {
        commitSoundPref({ volume: clamped, muted }, false);
      }
      viewRef.current = { ...viewRef.current, volume: clamped, muted };
      setView((current) => (current.volume === clamped && current.muted === muted ? current : { ...current, volume: clamped, muted }));
      send(api.setVolume(clamped));
    },
    [commitSoundPref, viewSoundRef],
  );

  const toggleMute = useCallback(() => {
    const next = !viewSoundRef.current.muted;
    viewSoundRef.current = { volume: viewSoundRef.current.volume, muted: next };
    if (!isAirPlayVolumeActive()) {
      commitSoundPref({ volume: viewSoundRef.current.volume, muted: next }, true);
    }
    viewRef.current = { ...viewRef.current, muted: next };
    setView((current) => (current.muted === next ? current : { ...current, muted: next }));
    send(api.setMuted(next));
  }, [commitSoundPref, viewSoundRef]);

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
