import { useSyncExternalStore } from "react";

/** 화면에 잠깐 띄우는 알림(복사했음 등). id는 띄울 때마다 달라, 같은 글을 거듭 띄워도 새 알림이다. */
export type Toast = { id: number; message: string };

const listeners = new Set<() => void>();
/** 마지막으로 띄운 알림. 사라진 뒤에도 남겨 두어, 사라지는 동안 글이 먼저 비지 않는다(언제 거둘지는 ToastLayer가 정한다). */
let current: Toast | null = null;

/** 알림을 띄운다. 이미 떠 있으면 글을 바꾸고 다시 처음부터 머문다. 루트 레이아웃의 ToastLayer가 그린다. */
export function showToast(message: string): void {
  current = { id: (current?.id ?? 0) + 1, message };
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useToast(): Toast | null {
  return useSyncExternalStore(subscribe, () => current);
}
