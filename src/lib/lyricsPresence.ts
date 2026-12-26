import { useCallback, useSyncExternalStore } from "react";

/**
 * 앱을 켠 뒤로 가사가 저장되어 있는지 확인된 곡(영상 ID → 있는지).
 * 검색 결과(검색칸 목록, 검색 결과 화면)는 받았을 때의 가사 유무를 들고 있어, 그 뒤에 가사를 저장하거나 지워도 "가사 있음" 표시가 바뀌지 않는다.
 * 재생 패널이 곡을 띄울 때마다 여기에 적고, 목록은 여기 적힌 곡이면 이것을, 아니면 받은 값을 본다.
 */
/** 장기 실행 세션에서 가사 유무 캐시가 무한히 커지지 않도록 상한을 둔다. */
const MAX_PRESENCE_ENTRIES = 500;
const EMPTY: ReadonlyMap<string, boolean> = new Map();
const presenceListeners = new Map<string, Set<() => void>>();
const revisionListeners = new Set<() => void>();
let current = EMPTY;
let revision = 0;

function subscribePresenceKey(videoId: string, listener: () => void): () => void {
  let targets = presenceListeners.get(videoId);
  if (!targets) {
    targets = new Set();
    presenceListeners.set(videoId, targets);
  }
  targets.add(listener);
  return () => {
    const currentTargets = presenceListeners.get(videoId);
    if (!currentTargets) return;
    currentTargets.delete(listener);
    if (currentTargets.size === 0) presenceListeners.delete(videoId);
  };
}

function notifyPresenceKey(videoId: string): void {
  const targets = presenceListeners.get(videoId);
  if (!targets) return;
  for (const listener of targets) listener();
}

function subscribeRevision(listener: () => void): () => void {
  revisionListeners.add(listener);
  return () => {
    revisionListeners.delete(listener);
  };
}

function getRevision(): number {
  return revision;
}

function setPresence(videoId: string, has: boolean): { changed: boolean; evicted?: string } {
  if (current.get(videoId) === has) return { changed: false };
  const next = new Map(current);
  next.delete(videoId);
  next.set(videoId, has);
  let evicted: string | undefined;
  if (next.size > MAX_PRESENCE_ENTRIES) {
    const oldest = next.keys().next().value;
    if (oldest !== undefined) {
      next.delete(oldest);
      evicted = oldest;
    }
  }
  current = next;
  return { changed: true, evicted };
}

export function markLyricsPresence(videoId: string, has: boolean): void {
  const { changed, evicted } = setPresence(videoId, has);
  if (!changed) return;
  notifyPresenceKey(videoId);
  if (evicted !== undefined && evicted !== videoId) notifyPresenceKey(evicted);
}

/** 특정 곡의 가사 유무만 videoId별 키 구독으로 받아 해당 곡의 줄만 다시 그린다. */
export function useHasLyrics(videoId: string, fallback: boolean): boolean {
  const subscribe = useCallback((listener: () => void) => subscribePresenceKey(videoId, listener), [videoId]);
  return useSyncExternalStore(subscribe, () => current.get(videoId) ?? fallback);
}

/**
 * 곡의 가사를 저장하거나 지우거나 되돌리거나 번역을 고쳤다. `has`는 그 뒤에 가사가 저장되어 있는지다(지웠으면 false).
 * 가사가 있는 곡의 목록(첫 화면, /lyrics)이 새로 받게 하고, 그 곡의 가사 유무도 적는다. 가사 창은 연 곡을 붙들고 있어
 * 재생 패널이 이미 다른 곡을 띄우고 있을 수 있으므로, 곡을 다시 받을 때를 기다리지 않는다.
 */
export function markLyricsSaved(videoId: string, has: boolean): void {
  revision += 1;
  const { changed, evicted } = setPresence(videoId, has);
  if (changed) {
    notifyPresenceKey(videoId);
    if (evicted !== undefined && evicted !== videoId) notifyPresenceKey(evicted);
  }
  for (const listener of revisionListeners) listener();
}

/** 복원된 곡은 한 번에 반영하고, 가사 목록도 한 번만 갱신한다. */
export function markLyricsRestored(ids: readonly string[]): void {
  if (!ids.length) return;
  const next = new Map(current);
  for (const id of ids) {
    next.delete(id);
    next.set(id, true);
    if (next.size > MAX_PRESENCE_ENTRIES) next.delete(next.keys().next().value!);
  }
  const previous = current;
  current = next;
  for (const id of presenceListeners.keys()) {
    if (previous.get(id) !== next.get(id)) notifyPresenceKey(id);
  }
  revision += 1;
  for (const listener of revisionListeners) listener();
}

/** 앱을 켠 뒤로 가사를 저장한 횟수. 값이 달라지면 가사가 있는 곡의 목록을 새로 받는다(useLoaded의 revision). */
export function useLyricsRevision(): number {
  return useSyncExternalStore(subscribeRevision, getRevision);
}
