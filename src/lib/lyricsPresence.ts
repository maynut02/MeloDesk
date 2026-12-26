import { useCallback, useSyncExternalStore } from "react";
import { api } from "./api";
import type { Song } from "./song";

/** 검색·재생으로 알게 된 값은 최근 500개만 보관한다. 저장으로 바뀐 값은 해당 줄이 보이는 동안 따로 붙든다. */
const MAX_PRESENCE_ENTRIES = 500;
type Presence = { has: boolean; committed: boolean };
type Subscription = { listeners: Set<() => void>; pinned?: Presence };
const recent = new Map<string, Presence>();
const subscriptions = new Map<string, Subscription>();
const revisionListeners = new Set<() => void>();
let revision = 0;

/** 같은 IPC 응답을 재사용하는 동안은 저장 뒤에 시작한 재조회도 원래 요청의 무효화 여부를 공유한다. */
type PendingRead = { promise: Promise<Song | null>; invalidated: boolean };
const pendingReads = new Map<string, PendingRead>();

function subscribePresenceKey(videoId: string, listener: () => void): () => void {
  let subscription = subscriptions.get(videoId);
  if (!subscription) {
    const entry = recent.get(videoId);
    subscription = { listeners: new Set(), pinned: entry?.committed ? entry : undefined };
    subscriptions.set(videoId, subscription);
  }
  subscription.listeners.add(listener);
  return () => {
    subscription.listeners.delete(listener);
    if (!subscription.listeners.size) subscriptions.delete(videoId);
  };
}

function presenceOf(videoId: string): Presence | undefined {
  return subscriptions.get(videoId)?.pinned ?? recent.get(videoId);
}

function notify(subscription: Subscription | undefined): void {
  if (subscription) for (const listener of subscription.listeners) listener();
}

function remember(videoId: string, entry: Presence): void {
  recent.delete(videoId);
  recent.set(videoId, entry);
  if (recent.size <= MAX_PRESENCE_ENTRIES) return;
  const oldest = recent.keys().next().value!;
  recent.delete(oldest);
  const subscription = subscriptions.get(oldest);
  if (!subscription?.pinned) notify(subscription);
}

function subscribeRevision(listener: () => void): () => void {
  revisionListeners.add(listener);
  return () => {
    revisionListeners.delete(listener);
  };
}

export function getLyricsRevision(): number {
  return revision;
}

/** 저장 결과가 있는 동안에는 검색 등에서 뒤늦게 도착한 가사 유무로 바꾸지 않는다. */
export function markLyricsPresence(videoId: string, has: boolean): void {
  const previous = presenceOf(videoId);
  if (previous?.committed || previous?.has === has) return;
  remember(videoId, { has, committed: false });
  notify(subscriptions.get(videoId));
}

/**
 * songs:get은 가사를 먼저 읽은 뒤 곡 정보를 기다린다. 그사이 이 곡을 변경했다면 응답을 버린다.
 * 저장 중에 시작한 읽기를 저장 후의 reload도 공유한 경우, 최신 요청만 IPC 종료 후 다시 읽는다.
 */
export async function readPlaybackSong(videoId: string, isCurrent: () => boolean): Promise<Song | null | undefined> {
  while (isCurrent()) {
    const promise = api.song(videoId);
    let read = pendingReads.get(videoId);
    if (read?.promise !== promise) {
      read = { promise, invalidated: false };
      pendingReads.set(videoId, read);
    }
    try {
      const song = await promise;
      if (read.invalidated) continue;
      if (!isCurrent()) return;
      if (song) markLyricsPresence(videoId, song.lines.length > 0);
      return song;
    } catch (error) {
      if (!read.invalidated) throw error;
    } finally {
      if (pendingReads.get(videoId) === read) pendingReads.delete(videoId);
    }
  }
}

/** 특정 곡의 가사 유무만 videoId별 키 구독으로 받아 해당 곡의 줄만 다시 그린다. */
export function useHasLyrics(videoId: string, fallback: boolean): boolean {
  const subscribe = useCallback((listener: () => void) => subscribePresenceKey(videoId, listener), [videoId]);
  return useSyncExternalStore(subscribe, () => presenceOf(videoId)?.has ?? fallback);
}

/** 절전 중인 미니 창이 보관한 한 곡의 변경만 기록한다. 복원한 전체 ID나 가사는 저장소로 보내지 않는다. */
export const MINI_LYRICS_VIDEO_KEY = "lyrics-player:mini-lyrics-video";
export const MINI_LYRICS_VERSION_KEY = "lyrics-player:mini-lyrics-version";

function signalMiniLyrics(ids: readonly string[]): void {
  try {
    const videoId = localStorage.getItem(MINI_LYRICS_VIDEO_KEY);
    if (!videoId || !ids.includes(videoId)) return;
    const version = Number(localStorage.getItem(MINI_LYRICS_VERSION_KEY)) || 0;
    localStorage.setItem(MINI_LYRICS_VERSION_KEY, String(version + 1));
  } catch {
    // 저장소 사용 불가로 이미 완료된 가사 저장을 실패로 알리지 않는다.
  }
}

function commitPresence(ids: readonly string[], has: boolean): void {
  if (!ids.length) return;
  const entry = { has, committed: true };
  const changed: Subscription[] = [];
  for (const id of ids) {
    const read = pendingReads.get(id);
    if (read) read.invalidated = true;
    const subscription = subscriptions.get(id);
    if (subscription) {
      if (presenceOf(id)?.has !== has) changed.push(subscription);
      subscription.pinned = entry;
    }
    recent.delete(id);
  }
  // 큰 백업도 마지막 500개만 캐시에 넣는다. 앞쪽의 구독 중인 곡은 위에서 이미 반영했다.
  for (let i = Math.max(0, ids.length - MAX_PRESENCE_ENTRIES); i < ids.length; i += 1) {
    remember(ids[i], entry);
  }
  revision += 1;
  signalMiniLyrics(ids);
  for (const subscription of changed) notify(subscription);
  for (const listener of revisionListeners) listener();
}

/** 저장·삭제·번역·버전 복원 후, 편집 중에 곡이 넘어갔더라도 대상 곡에 바로 반영한다. */
export function markLyricsSaved(videoId: string, has: boolean): void {
  commitPresence([videoId], has);
}

/** 복원한 곡이 몇 개든 가사 목록은 한 번만 갱신한다. */
export function markLyricsRestored(ids: readonly string[]): void {
  commitPresence(ids, true);
}

export function useLyricsRevision(): number {
  return useSyncExternalStore(subscribeRevision, getLyricsRevision);
}
