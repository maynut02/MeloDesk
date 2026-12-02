import { useSyncExternalStore } from "react";
import { api, apiErrorMessage } from "./api";
import type { AirPlayDeviceKind, AirPlaySpeaker, AirPlayState } from "./bridge";
import { DEFAULT_AIRPLAY_LATENCY_MS, setAirPlayLatencyMs, type AirPlayLatencyMs } from "./settings";
import { showToast } from "./toast";

export type { AirPlayDeviceKind, AirPlaySpeaker, AirPlayState, AirPlayStatus } from "./bridge";

const INITIAL_AIRPLAY: AirPlayState = {
  status: "disconnected",
  speakers: [],
  activeSpeaker: null,
  latencyMs: DEFAULT_AIRPLAY_LATENCY_MS,
  effectiveLeadMs: null,
  timing: null,
  error: null,
};

let current: AirPlayState = INITIAL_AIRPLAY;
let initialized = false;
const listeners = new Set<() => void>();

function sameSpeaker(a: AirPlaySpeaker | null, b: AirPlaySpeaker | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.id === b.id &&
    a.name === b.name &&
    a.address === b.address &&
    a.port === b.port &&
    (a.model ?? null) === (b.model ?? null) &&
    a.deviceKind === b.deviceKind
  );
}

function sameSpeakers(a: readonly AirPlaySpeaker[], b: readonly AirPlaySpeaker[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (!sameSpeaker(a[i], b[i])) return false;
  }
  return true;
}

function sameState(a: AirPlayState, b: AirPlayState): boolean {
  return (
    a.status === b.status &&
    a.latencyMs === b.latencyMs &&
    a.effectiveLeadMs === b.effectiveLeadMs &&
    a.timing === b.timing &&
    a.error === b.error &&
    sameSpeaker(a.activeSpeaker, b.activeSpeaker) &&
    sameSpeakers(a.speakers, b.speakers)
  );
}

function applyState(next: AirPlayState): void {
  const prevStatus = current.status;
  const prevError = current.error;
  if (sameState(current, next)) return;
  current = next;
  for (const listener of listeners) listener();

  if (next.status === "error" && next.error && (prevStatus !== "error" || prevError !== next.error)) {
    showToast(next.error);
  }
}

function ensureInitialized(): void {
  if (initialized || typeof window === "undefined" || !window.bridge?.onAirPlayState) return;
  initialized = true;
  api.onAirPlayState(applyState);
  api.airplayState().then(applyState, () => {});
}

function subscribe(listener: () => void): () => void {
  ensureInitialized();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function getSnapshot(): AirPlayState {
  ensureInitialized();
  return current;
}

/** AirPlay 장치 목록·연결 상태 전체를 구독한다. */
export function useAirPlayState(): AirPlayState {
  return useSyncExternalStore(subscribe, getSnapshot);
}

/** 현재 AirPlay에 연결되어 앱 볼륨이 기기 볼륨과 동기화 중인지 즉시 읽는다. */
export function isAirPlayVolumeActive(): boolean {
  return current.status === "connected";
}

const AIRPLAY_DEVICE_KIND_LABELS: Record<AirPlayDeviceKind, string> = {
  "homepod-mini": "HomePod mini",
  homepod: "HomePod",
  "apple-tv": "Apple TV",
  tv: "TV",
  soundbar: "사운드바",
  mac: "Mac",
  iphone: "iPhone",
  ipad: "iPad",
  speaker: "AirPlay 스피커",
};

/** AirPlay 기기 종류를 사용자용 표시 이름으로 바꾼다. */
export function airPlayDeviceKindLabel(kind?: AirPlayDeviceKind): string {
  return kind ? (AIRPLAY_DEVICE_KIND_LABELS[kind] ?? "AirPlay 스피커") : "AirPlay 스피커";
}

/** AirPlay 장치 목록 행의 상태·기기 종류 보조 문구를 만든다(IP는 툴팁으로만 노출). */
export function describeAirPlaySpeaker(speaker: AirPlaySpeaker, state: AirPlayState): string {
  const isSelected = state.activeSpeaker?.id === speaker.id;
  if (isSelected) {
    if (state.status === "connected") {
      const timing = state.timing ?? "AirPlay";
      const lead = state.effectiveLeadMs ?? state.latencyMs;
      return `연결됨 · ${timing} ${lead}ms`;
    }
    if (state.status === "connecting") return "연결 중…";
    if (state.status === "reconnecting") return "다시 연결 중…";
  }
  return airPlayDeviceKindLabel(speaker.deviceKind);
}

export function refreshAirPlay(): Promise<void> {
  ensureInitialized();
  return api.refreshAirPlay().then(
    (state) => applyState(state),
    (error: unknown) => showToast(apiErrorMessage(error, "AirPlay 장치를 찾지 못했습니다")),
  );
}

export function connectAirPlay(speaker: AirPlaySpeaker): Promise<void> {
  ensureInitialized();
  return api.connectAirPlay(speaker.id).then(
    () => showToast(`${speaker.name}에 연결하는 중…`),
    (error: unknown) => showToast(apiErrorMessage(error, "AirPlay 장치에 연결하지 못했습니다")),
  );
}

export function disconnectAirPlay(): Promise<void> {
  ensureInitialized();
  return api.disconnectAirPlay().then(
    () => showToast("로컬 Windows 오디오로 전환했습니다"),
    (error: unknown) => showToast(apiErrorMessage(error, "AirPlay 연결을 해제하지 못했습니다")),
  );
}

export function changeAirPlayLatency(latencyMs: AirPlayLatencyMs): Promise<void> {
  ensureInitialized();
  const wasConnected =
    current.status === "connected" || current.status === "connecting" || current.status === "reconnecting";
  setAirPlayLatencyMs(latencyMs);
  return api.setAirPlayLatency(latencyMs).then(
    () =>
      showToast(
        wasConnected
          ? `AirPlay 재생 지연을 ${latencyMs}ms로 변경해 다시 연결합니다`
          : `AirPlay 재생 지연이 ${latencyMs}ms로 설정되었습니다`,
      ),
    (error: unknown) => showToast(apiErrorMessage(error, "AirPlay 재생 지연을 변경하지 못했습니다")),
  );
}
