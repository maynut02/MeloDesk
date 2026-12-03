import { useSyncExternalStore } from "react";

export type ToastTone = "info" | "success" | "error";

export type ToastOptions = {
  tone?: ToastTone;
  durationMs?: number;
  dismissible?: boolean;
};

/** 화면에 잠깐 띄우는 알림(복사했음 등). id는 띄울 때마다 달라, 같은 글을 거듭 띄워도 새 알림이다. */
export type Toast = {
  id: number;
  message: string;
  tone: ToastTone;
  durationMs?: number;
  dismissible: boolean;
};

const ERROR_HINT = /실패|못했습니다|없습니다|오류|불러올 수 없|열 수 없|시작할 수 없/;
const SUCCESS_HINT =
  /복사되었습니다|저장되었습니다|추가되었습니다|수정되었습니다|담았습니다|구독했습니다|적용되었습니다|전환했습니다|변경되었습니다|켜졌습니다/;

function inferTone(message: string): ToastTone {
  if (ERROR_HINT.test(message)) return "error";
  if (SUCCESS_HINT.test(message)) return "success";
  return "info";
}

const listeners = new Set<() => void>();
/** 마지막으로 띄운 알림. 사라진 뒤에도 남겨 두어, 사라지는 동안 글이 먼저 비지 않는다(언제 거둘지는 ToastLayer가 정한다). */
let current: Toast | null = null;

/** 알림을 띄운다. 이미 떠 있으면 글을 바꾸고 다시 처음부터 머문다. 루트 레이아웃의 ToastLayer가 그린다. */
export function showToast(message: string, options?: ToastOptions | ToastTone): void {
  const normalized: ToastOptions = typeof options === "string" ? { tone: options } : (options ?? {});
  current = {
    id: (current?.id ?? 0) + 1,
    message,
    tone: normalized.tone ?? inferTone(message),
    durationMs: normalized.durationMs,
    dismissible: normalized.dismissible ?? true,
  };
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
