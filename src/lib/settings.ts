import { useSyncExternalStore } from "react";

/** 창 옆에 고정하는 패널(lib/sidePanels): 왼쪽의 메뉴, 오른쪽의 현재 재생목록 */
export type SidePanel = "nav" | "queue";

/** 오디오 스트림 품질(YouTube Music의 "오디오 품질": 높게·보통·낮게) */
export type AudioQuality = "high" | "normal" | "low";

export const LYRIC_SIZES = [
  { value: 24, label: "작게" },
  { value: 28, label: "기본" },
  { value: 34, label: "크게" },
] as const;
export type LyricSize = (typeof LYRIC_SIZES)[number]["value"];

/** 곡이 끝날 때 다음 곡으로 자연스럽게 페이드 전환하는 시간(초). 0이면 끄기. */
export type CrossfadeSeconds = 0 | 2 | 4 | 6 | 8 | 10 | 12;

/** AirPlay 송출 기준 시각부터 수신기 재생 시점까지의 여유 시간(ms). */
export type AirPlayLatencyMs = 20 | 30 | 50 | 100 | 150 | 250 | 500 | 1000;
export const AIRPLAY_LATENCY_OPTIONS: readonly AirPlayLatencyMs[] = [20, 30, 50, 100, 150, 250, 500, 1000];
export const DEFAULT_AIRPLAY_LATENCY_MS: AirPlayLatencyMs = 100;

/** 5밴드 그래픽 이퀄라이저 (60Hz, 230Hz, 910Hz, 3.6kHz, 14kHz, 각 -12 ~ +12 dB) */
export type EqBands = readonly [number, number, number, number, number];

export const EQ_BAND_LABELS: readonly string[] = ["60Hz", "230Hz", "910Hz", "3.6kHz", "14kHz"];
export const DEFAULT_EQ_BANDS: EqBands = [0, 0, 0, 0, 0];

export type EqPreset = {
  id: string;
  label: string;
  bands: EqBands;
};

export const EQ_PRESETS: readonly EqPreset[] = [
  { id: "flat", label: "평탄 (기본)", bands: [0, 0, 0, 0, 0] },
  { id: "bass", label: "저음 강조", bands: [5, 3, 0, -1, 1] },
  { id: "vocal", label: "보컬", bands: [-2, 1, 4, 3, 0] },
  { id: "pop", label: "팝", bands: [2, 1, 0, 2, 3] },
  { id: "rock", label: "록", bands: [4, 2, -1, 2, 4] },
  { id: "acoustic", label: "어쿠스틱", bands: [2, 1, 2, 2, 1] },
  { id: "electronic", label: "일렉트로닉", bands: [5, 2, -1, 2, 4] },
];

export function matchEqPreset(bands: EqBands): EqPreset | null {
  return (
    EQ_PRESETS.find((preset) =>
      preset.bands.every((value, idx) => Math.abs(value - bands[idx]) < 0.05),
    ) ?? null
  );
}

/** 이 기기에만 저장되는 설정. 종류가 늘면 여기에 필드를 더한다. */
export type Settings = {
  /** 현재 재생목록 뒤에 YouTube Music이 이어 주는 곡을 두고 이어 재생할지(YouTube Music의 "동적 목록"). */
  upNext: boolean;
  /** 재생 엔진이 고를 오디오 스트림 품질. 기본값은 "high"(높게). */
  audioQuality: AudioQuality;
  lyricSize: LyricSize;
  /** 곡이 자연스럽게 끝날 때 다음 곡과 겹쳐 전환할 시간(초). 기본값은 4초, 0이면 끄기. */
  crossfadeSeconds: CrossfadeSeconds;
  /** 곡마다 다른 음량(loudnessDb)을 일정하게 맞출지 */
  normalize: boolean;
  /** 5밴드 그래픽 이퀄라이저 dB 값 */
  eqBands: EqBands;
  /** AirPlay 재생 지연 시간(ms). 기본값은 100ms. */
  airplayLatencyMs: AirPlayLatencyMs;
  /** 창이 넓을 때 그 패널을 펼쳐 둘지. 메뉴 버튼과 현재 재생목록 버튼이 켜고 끈다. */
  sidePanels: Record<SidePanel, boolean>;
};

const DEFAULT_SETTINGS: Settings = {
  upNext: true,
  audioQuality: "high",
  lyricSize: 28,
  crossfadeSeconds: 4,
  normalize: false,
  eqBands: DEFAULT_EQ_BANDS,
  airplayLatencyMs: DEFAULT_AIRPLAY_LATENCY_MS,
  sidePanels: { nav: true, queue: true },
};
const STORAGE_KEY = "lyrics-player:settings";

const listeners = new Set<() => void>();
let current: Settings | null = null;
const SETTINGS_SAVE_DEBOUNCE_MS = 150;
let saveTimer: number | undefined;
let saveDirty = false;
let flushListenersAttached = false;

function flushSettingsSave(): void {
  if (saveTimer !== undefined) {
    window.clearTimeout(saveTimer);
    saveTimer = undefined;
  }
  if (!saveDirty || current === null) return;
  saveDirty = false;
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(current));
  } catch {
    // 저장소에 못 쓰면(용량 초과 등) 앱을 끌 때까지만 유지된다.
  }
}

function ensureFlushListeners(): void {
  if (flushListenersAttached || typeof window === "undefined") return;
  flushListenersAttached = true;
  const onVisibility = () => {
    if (document.visibilityState === "hidden") flushSettingsSave();
  };
  window.addEventListener("beforeunload", flushSettingsSave);
  window.addEventListener("pagehide", flushSettingsSave);
  document.addEventListener("visibilitychange", onVisibility);
}

function isLyricSize(value: unknown): value is LyricSize {
  return LYRIC_SIZES.some((size) => size.value === value);
}

function isAudioQuality(value: unknown): value is AudioQuality {
  return value === "high" || value === "normal" || value === "low";
}

function isCrossfadeSeconds(value: unknown): value is CrossfadeSeconds {
  return value === 0 || value === 2 || value === 4 || value === 6 || value === 8 || value === 10 || value === 12;
}

function isAirPlayLatencyMs(value: unknown): value is AirPlayLatencyMs {
  return (
    value === 20 ||
    value === 30 ||
    value === 50 ||
    value === 100 ||
    value === 150 ||
    value === 250 ||
    value === 500 ||
    value === 1000
  );
}

export function parseEqBands(value: unknown): EqBands {
  if (!Array.isArray(value) || value.length !== 5) return DEFAULT_EQ_BANDS;
  const nums = value.map((item) =>
    typeof item === "number" && Number.isFinite(item)
      ? Math.max(-12, Math.min(12, Math.round(item * 2) / 2)) + 0
      : null,
  );
  if (nums.some((n) => n === null)) return DEFAULT_EQ_BANDS;
  return [nums[0]!, nums[1]!, nums[2]!, nums[3]!, nums[4]!];
}

/** 저장해 둔 켜고 끄는 값들을 기본값 위에 덮는다. 모르는 이름과 참·거짓이 아닌 값은 버린다. */
function flags<Key extends string>(defaults: Record<Key, boolean>, stored: unknown): Record<Key, boolean> {
  const result = { ...defaults };
  if (!stored || typeof stored !== "object") return result;
  const values: Partial<Record<string, unknown>> = stored;
  for (const key of Object.keys(defaults) as Key[]) {
    const value = values[key];
    if (typeof value === "boolean") result[key] = value;
  }
  return result;
}

function parse(raw: string | null): Settings {
  let stored: Partial<Record<keyof Settings, unknown>> = {};
  try {
    const parsed: unknown = raw ? JSON.parse(raw) : null;
    if (parsed && typeof parsed === "object") stored = parsed;
  } catch {
    // 깨진 값은 기본값으로 덮는다.
  }
  return {
    upNext: typeof stored.upNext === "boolean" ? stored.upNext : DEFAULT_SETTINGS.upNext,
    audioQuality: isAudioQuality(stored.audioQuality) ? stored.audioQuality : DEFAULT_SETTINGS.audioQuality,
    lyricSize: isLyricSize(stored.lyricSize) ? stored.lyricSize : DEFAULT_SETTINGS.lyricSize,
    crossfadeSeconds: isCrossfadeSeconds(stored.crossfadeSeconds) ? stored.crossfadeSeconds : DEFAULT_SETTINGS.crossfadeSeconds,
    normalize: typeof stored.normalize === "boolean" ? stored.normalize : DEFAULT_SETTINGS.normalize,
    eqBands: parseEqBands(stored.eqBands),
    airplayLatencyMs: isAirPlayLatencyMs(stored.airplayLatencyMs)
      ? stored.airplayLatencyMs
      : DEFAULT_SETTINGS.airplayLatencyMs,
    sidePanels: flags(DEFAULT_SETTINGS.sidePanels, stored.sidePanels),
  };
}

function getSnapshot(): Settings {
  if (current === null) {
    let raw: string | null = null;
    try {
      raw = localStorage.getItem(STORAGE_KEY);
    } catch {
      // 저장소를 못 읽으면 기본값으로 시작한다.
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

function sameEqBands(a: EqBands, b: EqBands): boolean {
  return a === b || (a[0] === b[0] && a[1] === b[1] && a[2] === b[2] && a[3] === b[3] && a[4] === b[4]);
}

function updateSettings(patch: Partial<Settings>, debouncePersist = false): void {
  const previous = getSnapshot();
  const normalizedPatch: Partial<Settings> =
    patch.eqBands !== undefined ? { ...patch, eqBands: parseEqBands(patch.eqBands) } : patch;
  let changed = false;
  if (normalizedPatch.upNext !== undefined && normalizedPatch.upNext !== previous.upNext) changed = true;
  if (normalizedPatch.audioQuality !== undefined && normalizedPatch.audioQuality !== previous.audioQuality) changed = true;
  if (normalizedPatch.lyricSize !== undefined && normalizedPatch.lyricSize !== previous.lyricSize) changed = true;
  if (normalizedPatch.crossfadeSeconds !== undefined && normalizedPatch.crossfadeSeconds !== previous.crossfadeSeconds) changed = true;
  if (normalizedPatch.normalize !== undefined && normalizedPatch.normalize !== previous.normalize) changed = true;
  if (normalizedPatch.eqBands !== undefined && !sameEqBands(normalizedPatch.eqBands, previous.eqBands)) changed = true;
  if (normalizedPatch.airplayLatencyMs !== undefined && normalizedPatch.airplayLatencyMs !== previous.airplayLatencyMs) changed = true;
  if (
    normalizedPatch.sidePanels !== undefined &&
    (normalizedPatch.sidePanels.nav !== previous.sidePanels.nav || normalizedPatch.sidePanels.queue !== previous.sidePanels.queue)
  ) {
    changed = true;
  }
  if (!changed) return;
  current = { ...previous, ...normalizedPatch };
  saveDirty = true;
  if (debouncePersist && typeof window !== "undefined") {
    ensureFlushListeners();
    window.clearTimeout(saveTimer);
    saveTimer = window.setTimeout(flushSettingsSave, SETTINGS_SAVE_DEBOUNCE_MS);
  } else {
    flushSettingsSave();
  }
  for (const listener of listeners) listener();
}

/** YouTube Music의 동적 목록(현재 재생목록 뒤에 이어 주는 곡)을 켜거나 끈다. */
export function toggleUpNext(): void {
  updateSettings({ upNext: !getSnapshot().upNext });
}

export function getLyricSize(): LyricSize {
  return getSnapshot().lyricSize;
}

export function setLyricSize(lyricSize: LyricSize): void {
  if (isLyricSize(lyricSize)) updateSettings({ lyricSize });
}

export function useLyricSize(): LyricSize {
  return useSyncExternalStore(subscribe, getLyricSize);
}

/** 저장된 오디오 품질을 읽는다(앱 시작 시 재생 엔진과 맞출 때 쓴다). */
export function getAudioQuality(): AudioQuality {
  return getSnapshot().audioQuality;
}

/** 오디오 품질을 저장한다. */
export function setAudioQuality(audioQuality: AudioQuality): void {
  if (!isAudioQuality(audioQuality)) return;
  updateSettings({ audioQuality });
}

/** 저장된 크로스페이드 시간(초)을 읽는다(앱 시작 시 재생 엔진과 맞출 때 쓴다). */
export function getCrossfadeSeconds(): CrossfadeSeconds {
  return getSnapshot().crossfadeSeconds;
}

/** 크로스페이드 시간(초)을 저장한다. */
export function setCrossfadeSeconds(crossfadeSeconds: CrossfadeSeconds): void {
  if (!isCrossfadeSeconds(crossfadeSeconds)) return;
  updateSettings({ crossfadeSeconds });
}

/** 옆 패널 하나를 펼치거나 접는다. */
export function toggleSidePanel(panel: SidePanel): void {
  if (panel !== "nav" && panel !== "queue") return;
  const { sidePanels } = getSnapshot();
  updateSettings({ sidePanels: { ...sidePanels, [panel]: !sidePanels[panel] } });
}

/** 특정 옆 패널("nav" | "queue")의 펼침 상태만 구독해 EQ·품질 등 무관한 설정 변경에 다시 그리지 않는다. */
export function useSidePanel(panel: SidePanel): boolean {
  return useSyncExternalStore(subscribe, () => getSnapshot().sidePanels[panel]);
}

/** 동적 목록을 켜 두었는지. 이 값만 읽어, 다른 설정(옆 패널 여닫기)이 바뀔 때는 다시 그리지 않는다. */
export function useUpNext(): boolean {
  return useSyncExternalStore(subscribe, () => getSnapshot().upNext);
}

/** 오디오 품질 설정("high" | "normal" | "low"). 이 값만 구독한다. */
export function useAudioQuality(): AudioQuality {
  return useSyncExternalStore(subscribe, () => getSnapshot().audioQuality);
}

/** 크로스페이드 시간 설정(0 | 2 | 4 | 6 | 8 | 10 | 12). 이 값만 구독한다. */
export function useCrossfadeSeconds(): CrossfadeSeconds {
  return useSyncExternalStore(subscribe, () => getSnapshot().crossfadeSeconds);
}

export function getNormalize(): boolean {
  return getSnapshot().normalize;
}

export function setNormalize(normalize: boolean): void {
  if (typeof normalize !== "boolean") return;
  updateSettings({ normalize });
}

export function useNormalize(): boolean {
  return useSyncExternalStore(subscribe, () => getSnapshot().normalize);
}

export function getEqBands(): EqBands {
  return getSnapshot().eqBands;
}

export function setEqBands(eqBands: EqBands): void {
  updateSettings({ eqBands: parseEqBands(eqBands) }, true);
}

export function useEqBands(): EqBands {
  return useSyncExternalStore(subscribe, () => getSnapshot().eqBands);
}

export function getAirPlayLatencyMs(): AirPlayLatencyMs {
  return getSnapshot().airplayLatencyMs;
}

export function setAirPlayLatencyMs(airplayLatencyMs: AirPlayLatencyMs): void {
  if (!isAirPlayLatencyMs(airplayLatencyMs)) return;
  updateSettings({ airplayLatencyMs });
}

export function useAirPlayLatencyMs(): AirPlayLatencyMs {
  return useSyncExternalStore(subscribe, () => getSnapshot().airplayLatencyMs);
}
