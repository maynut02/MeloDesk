import { useCallback, useRef } from "react";
import { createLocalStore, readJson } from "./localStore";
import { IDLE_PLAYER, type PlayerState } from "./player";
import { isVideoId } from "./youtube";

/** 이동 직후 엔진이 아직 옛 위치를 알려 오는 동안, 최대 이만큼 목표 위치를 유지한다. */
export const SEEK_SETTLE_MS = 1500;
/** 알려 온 위치가 목표에서 이 범위 안이면 이동이 끝난 것으로 본다. */
export const SEEK_TOLERANCE_MS = 1000;
/** 엔진 하트비트와 GPU 진행 막대 기준점의 오차가 이 값을 넘으면 진행 막대를 즉시 재동기화한다(ms). */
export const DRIFT_RESYNC_MS = 350;
/** 재생 중 마지막 재생 위치를 저장하는 최소 간격(ms) */
export const POSITION_SAVE_INTERVAL_MS = 5000;
/** 앱 재실행 시 이 값 이상 들었던 곡만 이어 듣기 위치로 복원한다(ms) */
export const MIN_RESTORE_MS = 3000;
/** 곡 종료 직전(5초 이내)은 이어 듣기 대신 처음부터 재생한다(ms) */
export const END_GUARD_MS = 5000;
/** 음량 막대를 드래그하는 동안 동기 localStorage 쓰기를 몰아서 적는 지연(ms) */
export const SOUND_SAVE_DEBOUNCE_MS = 150;

export type StoredPosition = { videoId: string; positionMs: number; durationMs: number };
export type SoundPref = Pick<PlayerState, "volume" | "muted">;
export type PendingSeek = { ms: number; until: number };
export type ClockAnchor = { posMs: number; perfMs: number };

export const positionStore = createLocalStore<StoredPosition | null>("lyrics-player:position", (raw) => {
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

/**
 * 사용자가 정한 음량과 음소거. 오디오 엔진은 켤 때마다 기본 음량(100)으로 시작하므로,
 * 이 기기에 적어 두었다가 패널이 뜰 때 엔진에 다시 넣는다. 사용자가 바꿀 때만 적는다(엔진이 알려 오는 값은 적지 않는다).
 */
export const soundStore = createLocalStore<SoundPref>("lyrics-player:sound", (raw) => {
  const stored = readJson(raw);
  const { volume, muted } = typeof stored === "object" && stored !== null ? (stored as Record<string, unknown>) : {};
  return {
    volume: typeof volume === "number" && Number.isInteger(volume) && volume >= 0 && volume <= 100 ? volume : IDLE_PLAYER.volume,
    muted: typeof muted === "boolean" ? muted : IDLE_PLAYER.muted,
  };
});

/** 마지막으로 저장한 재생 위치 키. 같은 값으로 localStorage에 거듭 쓰지 않는다. */
let lastSavedPositionKey: string | null | undefined;

export function clearPlaybackPosition(): void {
  if (lastSavedPositionKey === null) return;
  lastSavedPositionKey = null;
  positionStore.write(null);
}

export function savePlaybackPosition(videoId: string, posMs: number, durationMs: number): void {
  if (!isVideoId(videoId) || !Number.isFinite(posMs)) return;
  const safeDur = Number.isFinite(durationMs) && durationMs > 0 ? durationMs : 0;
  if (posMs < MIN_RESTORE_MS || (safeDur > 0 && safeDur - posMs < END_GUARD_MS)) {
    clearPlaybackPosition();
    return;
  }
  const roundedPos = Math.round(posMs);
  const roundedDur = Math.round(safeDur);
  const key = `${videoId}:${roundedPos}:${roundedDur}`;
  if (lastSavedPositionKey === key) return;
  lastSavedPositionKey = key;
  positionStore.write({ videoId, positionMs: roundedPos, durationMs: roundedDur });
}

/** 요청이 거절돼도(앱이 닫히는 중 등) 할 일이 없다. 재생 상태는 엔진이 따로 알려 온다. */
export function sendPlayerCommand(request: Promise<unknown>): void {
  request.catch(() => {});
}

/** 탐색 목표 시각(ms)을 유한한 `[0, durationMs]` 범위로 맞춘다. NaN/Infinity는 null로 거절한다. */
export function clampSeekTarget(ms: number, durationMs: number): number | null {
  if (!Number.isFinite(ms)) return null;
  const safeDuration = Number.isFinite(durationMs) && durationMs > 0 ? durationMs : 0;
  return Math.max(0, safeDuration > 0 ? Math.min(ms, safeDuration) : ms);
}

/** 음량을 정수 `0..100`으로 반올림·고정한다. NaN/Infinity는 null로 거절한다. */
export function clampVolume(next: number): number | null {
  if (!Number.isFinite(next)) return null;
  return Math.min(100, Math.max(0, Math.round(next)));
}

/** 단조 시계 기준점으로부터 현재 재생 시각(ms)을 보간한다. 항상 유한하고 0 이상(`durationMs > 0`이면 그 이하)이다. */
export function readInterpolatedMs(
  status: PlayerState["status"],
  durationMs: number,
  anchor: ClockAnchor,
  nowPerf: number,
): number {
  const base = Number.isFinite(anchor.posMs) ? Math.max(0, anchor.posMs) : 0;
  const elapsed = status === "playing" && Number.isFinite(anchor.perfMs) ? Math.max(0, nowPerf - anchor.perfMs) : 0;
  const raw = base + elapsed;
  return Number.isFinite(durationMs) && durationMs > 0 ? Math.min(raw, durationMs) : raw;
}

/**
 * 앱 시작 시 자동 재생 없이 올려 둘 마지막 곡의 복원 위치(`startMs`)와 초기 곡 길이(`durationMs`)를 결정한다.
 * - 저장 위치가 `MIN_RESTORE_MS` 이상이면 해당 위치를 복원하고, 그보다 큰 길이 힌트(`saved.durationMs` → `fallbackDurationMs`)를 채택한다.
 * - 마지막 위치가 `0:00`이라 저장 위치가 비어 있더라도 곡 길이 힌트가 있으면 `durationMs`를 채워 재생 전 `0:00 / 0:00` 고정을 방지한다.
 */
export function resolveInitialRestore(
  saved: StoredPosition | null,
  videoId: string,
  fallbackDurationMs: number,
): { startMs: number; durationMs: number } {
  const matched = saved && saved.videoId === videoId ? saved : null;
  const savedDur = matched && Number.isFinite(matched.durationMs) && matched.durationMs > 0 ? matched.durationMs : 0;
  const fallbackDur = Number.isFinite(fallbackDurationMs) && fallbackDurationMs > 0 ? fallbackDurationMs : 0;
  if (matched && Number.isFinite(matched.positionMs) && matched.positionMs >= MIN_RESTORE_MS) {
    const startMs = matched.positionMs;
    const durationMs = savedDur > startMs ? savedDur : fallbackDur > startMs ? fallbackDur : 0;
    return { startMs, durationMs };
  }
  return { startMs: 0, durationMs: savedDur > 0 ? savedDur : fallbackDur };
}

/**
 * 이어 듣기 복원 곡이 일시정지·불러오기·버퍼링 중에 엔진이 아직 실제 곡 길이를 확정하지 못해
 * `durationMs === 0`을 보낼 때도 직전/복원 곡 길이를 유지해 진행 막대가 0:00으로 튀지 않게 한다.
 */
export function resolveRestoredDurationMs(
  incomingDurationMs: number,
  status: PlayerState["status"],
  restoredDurationMs: number,
): number {
  if (
    incomingDurationMs === 0 &&
    (status === "paused" || status === "loading" || status === "buffering") &&
    Number.isFinite(restoredDurationMs) &&
    restoredDurationMs > 0
  ) {
    return restoredDurationMs;
  }
  return incomingDurationMs;
}

/**
 * 엔진 하트비트 수신 시 진행 중인 탐색(`pending`)과 비교해 낡은 하트비트를 걸러낸다.
 * `readMs()`가 아닌 `receive()`에서 판정해야 seek 직후의 첫 읽기가 `pending`을 스스로 지워 버리지 않는다.
 */
export function settleIncomingPosition(
  incomingPos: number,
  pending: PendingSeek | null,
  nowPerf: number,
): { posMs: number; nextPending: PendingSeek | null; held: boolean } {
  const safeIncoming = Number.isFinite(incomingPos) ? Math.max(0, incomingPos) : 0;
  if (!pending) return { posMs: safeIncoming, nextPending: null, held: false };
  if (nowPerf > pending.until || Math.abs(safeIncoming - pending.ms) < SEEK_TOLERANCE_MS) {
    return { posMs: safeIncoming, nextPending: null, held: false };
  }
  return { posMs: pending.ms, nextPending: pending, held: true };
}

/** 음량·음소거의 메모리 캐시와 디바운스 `localStorage` 저장을 `usePlayer`·`useMiniPlayerState`가 함께 쓴다. */
export function useSoundPersistence(initial: SoundPref) {
  const soundPrefRef = useRef<SoundPref>({ volume: initial.volume, muted: initial.muted });
  const viewSoundRef = useRef<SoundPref>({ volume: initial.volume, muted: initial.muted });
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

  const commitSoundPref = useCallback(
    (next: SoundPref, immediate: boolean) => {
      soundPrefRef.current = next;
      if (immediate) {
        soundDirtyRef.current = true;
        flushSoundSave();
      } else {
        scheduleSoundSave();
      }
    },
    [flushSoundSave, scheduleSoundSave],
  );

  return { soundPrefRef, viewSoundRef, flushSoundSave, commitSoundPref };
}
