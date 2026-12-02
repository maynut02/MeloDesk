/**
 * 분리된 미니 플레이어 창(`mini-player`)과 귀속 재생목록 창(`mini-queue`)이 공유하는
 * Tauri 이벤트·IPC 계약과 모션 유틸리티.
 */
export type MiniQueueSide = "up" | "down";

export type MiniQueueState = {
  open: boolean;
  side: MiniQueueSide;
};

export type MiniQueueEvent = {
  open: boolean;
  side: MiniQueueSide;
  reducedMotion: boolean;
};

export const MINI_QUEUE_STATE_EVENT = "mini:queueState";

export function prefersReducedMotion(): boolean {
  return typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}
