import { useSyncExternalStore } from "react";
import { api } from "./api";
import type { AccountStatus } from "./bridge";

const listeners = new Set<() => void>();
let current: AccountStatus | null = null;
let started = false;
let fetched = false;
let inFlight = false;
let notified = false;

function setStatus(next: AccountStatus): void {
  if (
    current !== null &&
    current.connected === next.connected &&
    current.email === next.email &&
    current.name === next.name
  ) {
    return;
  }
  current = next;
  for (const listener of listeners) listener();
}

function ensureStarted(): void {
  if (started || typeof window === "undefined" || !window.bridge) return;
  started = true;
  api.onAccountChange((next) => {
    notified = true;
    fetched = true;
    setStatus(next);
  });
}

function ensureFetched(): void {
  if (fetched || inFlight || typeof window === "undefined" || !window.bridge) return;
  inFlight = true;
  api
    .accountStatus()
    .then(
      (first) => {
        fetched = true;
        if (!notified) setStatus(first);
      },
      // 모르는 채로 둔다. 화면은 "확인 중"으로 남고, 상태가 바뀌면 알림으로 채워진다.
      () => {},
    )
    .finally(() => {
      inFlight = false;
    });
}

if (typeof window !== "undefined" && window.bridge) {
  ensureStarted();
  ensureFetched();
}

function subscribe(listener: () => void): () => void {
  ensureStarted();
  ensureFetched();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getAccountStatus(): AccountStatus | null {
  return current;
}

/**
 * YouTube Music 계정 연결 상태. 아직 모르면 null이다.
 * 로그인 창에서 로그인하거나 연결을 해제하면 백엔드가 알려 주는 대로 바뀐다.
 * 모든 화면이 하나의 구독을 나눠 써, 화면을 옮겨 다녀도 중복 요청과 리스너를 만들지 않는다.
 */
export function useAccountStatus(): AccountStatus | null {
  return useSyncExternalStore(subscribe, getAccountStatus);
}
