import { useSyncExternalStore } from "react";

/** 이 기기에만 저장되는 검색 기록. 최근 검색어가 앞에 온다. */
const STORAGE_KEY = "lyrics-player:search-history";
/** 이보다 오래된 검색어는 지운다. */
const MAX_ENTRIES = 10;
const EMPTY: readonly string[] = [];

const listeners = new Set<() => void>();
let current: readonly string[] | null = null;

function parse(raw: string | null): readonly string[] {
  try {
    const parsed: unknown = raw ? JSON.parse(raw) : null;
    if (Array.isArray(parsed)) {
      return parsed.filter((entry): entry is string => typeof entry === "string" && entry.trim() !== "").slice(0, MAX_ENTRIES);
    }
  } catch {
    // 깨진 값은 빈 기록으로 덮는다.
  }
  return EMPTY;
}

function getSnapshot(): readonly string[] {
  if (current === null) {
    let raw: string | null = null;
    try {
      raw = localStorage.getItem(STORAGE_KEY);
    } catch {
      // 저장소를 못 읽으면 빈 기록으로 시작한다.
    }
    current = parse(raw);
  }
  return current;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function save(next: readonly string[]): void {
  current = next;
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    // 저장소에 못 쓰면(용량 초과 등) 앱을 끌 때까지만 유지된다.
  }
  for (const listener of listeners) listener();
}

/** 검색어를 맨 앞에 둔다. 이미 있던 검색어는 앞으로 옮긴다. */
export function addSearchHistory(query: string): void {
  const text = query.trim();
  if (!text) return;
  const previous = getSnapshot();
  if (previous[0] === text) return;
  save([text, ...previous.filter((entry) => entry !== text)].slice(0, MAX_ENTRIES));
}

export function removeSearchHistory(query: string): void {
  const previous = getSnapshot();
  if (!previous.includes(query)) return;
  save(previous.filter((entry) => entry !== query));
}

export function useSearchHistory(): readonly string[] {
  return useSyncExternalStore(subscribe, getSnapshot);
}
