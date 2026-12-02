import { useSyncExternalStore } from "react";
import { api } from "./api";
import { showToast } from "./toast";

export type SleepTimerPreset = "off" | "track" | 15 | 30 | 45 | 60;

export type SleepTimerSnapshot = {
  mode: "off" | "track" | "timer";
  preset: SleepTimerPreset;
  /** 남은 초(mode === "timer"일 때만 양수) */
  remainingSec: number;
};

const OFF_SNAPSHOT: SleepTimerSnapshot = { mode: "off", preset: "off", remainingSec: 0 };
const TRACK_SNAPSHOT: SleepTimerSnapshot = { mode: "track", preset: "track", remainingSec: 0 };

let mode: "off" | "track" | "timer" = "off";
let activePreset: SleepTimerPreset = "off";
let endsAt = 0;
let intervalId: number | null = null;
let snapshot: SleepTimerSnapshot = OFF_SNAPSHOT;
const listeners = new Set<() => void>();

function emit(): void {
  const next: SleepTimerSnapshot =
    mode === "off"
      ? OFF_SNAPSHOT
      : mode === "track"
        ? TRACK_SNAPSHOT
        : { mode: "timer", preset: activePreset, remainingSec: Math.max(0, Math.ceil((endsAt - Date.now()) / 1000)) };
  if (next.mode === snapshot.mode && next.preset === snapshot.preset && next.remainingSec === snapshot.remainingSec) return;
  snapshot = next;
  for (const listener of listeners) listener();
}

function clearIntervalTimer(): void {
  if (intervalId !== null) {
    window.clearInterval(intervalId);
    intervalId = null;
  }
}

function finishSleep(): void {
  clearIntervalTimer();
  mode = "off";
  activePreset = "off";
  endsAt = 0;
  emit();
  void api.pause().catch(() => {});
  showToast("취침 타이머가 종료되어 재생을 멈췄습니다");
}

export function setSleepTimer(preset: SleepTimerPreset): void {
  clearIntervalTimer();
  if (preset === "off") {
    mode = "off";
    activePreset = "off";
    endsAt = 0;
    emit();
    showToast("취침 타이머가 꺼졌습니다");
    return;
  }
  if (preset === "track") {
    mode = "track";
    activePreset = "track";
    endsAt = 0;
    emit();
    showToast("현재 곡이 끝나면 재생이 멈춥니다");
    return;
  }
  mode = "timer";
  activePreset = preset;
  endsAt = Date.now() + preset * 60 * 1000;
  emit();
  showToast(`${preset}분 뒤 재생이 멈춥니다`);
  intervalId = window.setInterval(() => {
    if (Date.now() >= endsAt) {
      finishSleep();
      return;
    }
    emit();
  }, 1000);
}

/** 곡이 자연 종료됐을 때 호출한다. "현재 곡 끝나면 정지"가 켜져 있으면 끄고 true를 돌려준다. */
export function consumeEndOfTrackSleep(): boolean {
  if (mode !== "track") return false;
  mode = "off";
  activePreset = "off";
  endsAt = 0;
  emit();
  void api.pause().catch(() => {});
  showToast("취침 타이머로 재생을 멈췄습니다");
  return true;
}

export function isEndOfTrackSleep(): boolean {
  return mode === "track";
}

export function formatSleepRemaining(sec: number): string {
  const mins = Math.floor(sec / 60);
  const rem = sec % 60;
  return `${mins}:${String(rem).padStart(2, "0")}`;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useSleepTimer(): SleepTimerSnapshot {
  return useSyncExternalStore(subscribe, () => snapshot);
}
