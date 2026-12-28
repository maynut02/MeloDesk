import { useSyncExternalStore } from "react";

const reducedMotionQuery =
  typeof window !== "undefined" && typeof window.matchMedia === "function"
    ? window.matchMedia("(prefers-reduced-motion: reduce)")
    : null;

const coarsePointerQuery =
  typeof window !== "undefined" && typeof window.matchMedia === "function"
    ? window.matchMedia("(hover: none), (pointer: coarse)")
    : null;

/** 사용자가 OS·브라우저에서 '움직임 줄이기'를 켰는지 단일 공유 MediaQueryList로 읽는다. */
export function prefersReducedMotion(): boolean {
  return reducedMotionQuery?.matches ?? false;
}

function subscribeReducedMotion(callback: () => void): () => void {
  reducedMotionQuery?.addEventListener("change", callback);
  return () => reducedMotionQuery?.removeEventListener("change", callback);
}

/** CSS와 함께 바뀌어야 하는 키보드·말풍선 동작에 쓴다. */
export function useReducedMotion(): boolean {
  return useSyncExternalStore(subscribeReducedMotion, prefersReducedMotion, prefersReducedMotion);
}

function subscribeCoarsePointer(callback: () => void): () => void {
  if (!coarsePointerQuery) return () => {};
  coarsePointerQuery.addEventListener("change", callback);
  return () => coarsePointerQuery.removeEventListener("change", callback);
}

function getCoarsePointerSnapshot(): boolean {
  return coarsePointerQuery?.matches ?? false;
}

function getServerCoarsePointerSnapshot(): boolean {
  return false;
}

/** 터치·호버 불가 포인터 환경인지 단일 공유 MediaQueryList로 구독한다. */
export function useCoarsePointer(): boolean {
  return useSyncExternalStore(subscribeCoarsePointer, getCoarsePointerSnapshot, getServerCoarsePointerSnapshot);
}
