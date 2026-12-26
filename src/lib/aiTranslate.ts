import { useSyncExternalStore } from "react";
import { api } from "./api";
import type {
  AiConfigSummary,
  AiModelOption,
  AiProvider,
  AiProviderSummary,
  AiTranslationOptions,
  SaveAiProviderInput,
  SpeechLevel,
  TestAiProviderInput,
  TestAiProviderResult,
  TranslateLyricsInput,
  TranslateLyricsResult,
  TranslationStyle,
} from "./bridge";

export const AI_PROVIDER_ORDER: readonly AiProvider[] = ["openai", "anthropic", "gemini", "custom"];

export const DEFAULT_AI_TRANSLATION_OPTIONS: AiTranslationOptions = {
  style: "natural",
  speechLevel: "auto",
  polish: false,
};

export const TRANSLATION_STYLE_OPTIONS: readonly {
  readonly value: TranslationStyle;
  readonly label: string;
}[] = [
  { value: "natural", label: "의역" },
  { value: "faithful", label: "원문 충실" },
];

export const SPEECH_LEVEL_OPTIONS: readonly {
  readonly value: SpeechLevel;
  readonly label: string;
}[] = [
  { value: "auto", label: "자동" },
  { value: "casual", label: "반말" },
  { value: "polite", label: "해요체" },
];

export function resolveAiOptions(config: AiConfigSummary | null): AiTranslationOptions {
  return config?.options ?? DEFAULT_AI_TRANSLATION_OPTIONS;
}

export type AiProviderMeta = {
  label: string;
  keyPlaceholder: string;
  keyOptional?: boolean;
};

export const AI_PROVIDER_META: Record<AiProvider, AiProviderMeta> = {
  openai: {
    label: "OpenAI",
    keyPlaceholder: "sk-…",
  },
  anthropic: {
    label: "Claude",
    keyPlaceholder: "sk-ant-…",
  },
  gemini: {
    label: "Gemini",
    keyPlaceholder: "AIza…",
  },
  custom: {
    label: "커스텀",
    keyPlaceholder: "API 키 (로컬 서버는 비워도 됨)",
    keyOptional: true,
  },
};

/**
 * 가사가 한국어 번역이 필요한 외국어 위주인지 판별한다.
 * - 문자가 전혀 없는 기호/간주 전용 가사는 false
 * - 음절 밀도 보정(한글·비라틴 2배, 라틴 1배) 기준 한글 비중이 50% 이상이면 이미 한국어 가사로 보아 false
 */
const HANGUL_CHAR_RE = /\p{Script=Hangul}/u;
const LATIN_CHAR_RE = /\p{Script=Latin}/u;
const LETTER_CHAR_RE = /\p{Letter}/u;

export function shouldOfferKoreanTranslation(lines: readonly { text: string }[]): boolean {
  let hangul = 0;
  let latin = 0;
  let other = 0;

  for (const line of lines) {
    for (const ch of line.text) {
      if (!LETTER_CHAR_RE.test(ch)) continue;
      if (HANGUL_CHAR_RE.test(ch)) hangul += 1;
      else if (LATIN_CHAR_RE.test(ch)) latin += 1;
      else other += 1;
    }
  }

  const hangulUnits = hangul * 2;
  const totalUnits = hangulUnits + latin + other * 2;
  if (totalUnits === 0) return false;
  return hangulUnits / totalUnits < 0.5;
}

/** 프로바이더에서 선택 가능한 모델 목록(사용자 지정 · 서버 조회)을 중복 없이 합친다. */
export function getProviderModels(provider: AiProviderSummary): AiModelOption[] {
  const seen = new Set<string>();
  const out: AiModelOption[] = [];

  const custom = provider.customModel?.trim();
  if (custom && !seen.has(custom)) {
    seen.add(custom);
    out.push({ id: custom, label: custom });
  }

  for (const id of provider.fetchedModels) {
    const trimmed = id.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push({ id: trimmed, label: trimmed });
  }

  return out;
}

export function getConfiguredProviders(config: AiConfigSummary | null): AiProviderSummary[] {
  if (!config) return [];
  return config.providers.filter((entry) => entry.configured);
}

/** 현재 사용할 (프로바이더, 모델) 조합을 결정한다. 저장된 선택이 삭제됐으면 사용 가능한 첫 조합으로 폴백한다. */
export function resolveActiveSelection(
  config: AiConfigSummary | null,
): { provider: AiProvider; model: string } | null {
  const configured = getConfiguredProviders(config);
  if (configured.length === 0) return null;

  if (config?.selectedProvider) {
    const match = configured.find((p) => p.provider === config.selectedProvider);
    if (match) {
      const savedModel = config.selectedModel?.trim();
      if (savedModel) {
        return { provider: match.provider, model: savedModel };
      }
      const first = getProviderModels(match)[0]?.id;
      if (first) return { provider: match.provider, model: first };
    }
  }

  for (const entry of configured) {
    const first = getProviderModels(entry)[0]?.id;
    if (first) return { provider: entry.provider, model: first };
  }

  return { provider: configured[0].provider, model: "" };
}

/** 설정 메뉴의 한 줄 요약 문구 */
export function formatAiConfigSummary(config: AiConfigSummary | null): string {
  if (config === null) return "확인 중";
  const configured = getConfiguredProviders(config);
  if (configured.length === 0) return "미설정";
  const active = resolveActiveSelection(config);
  if (active && active.model) {
    const base = `${AI_PROVIDER_META[active.provider].label}, ${active.model}`;
    return config.options.polish ? `${base}, 2단계` : base;
  }
  return `${configured.length}개 연결됨`;
}

const listeners = new Set<() => void>();
let current: AiConfigSummary | null = null;
let fetched = false;
let inFlight: Promise<AiConfigSummary> | null = null;

function emit(next: AiConfigSummary): void {
  current = next;
  fetched = true;
  for (const listener of listeners) listener();
}

function ensureFetched(): void {
  if (fetched || inFlight || typeof window === "undefined" || !window.bridge) return;
  void refreshAiConfig().catch(() => {});
}

function subscribe(listener: () => void): () => void {
  ensureFetched();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getAiConfig(): AiConfigSummary | null {
  return current;
}

export function useAiConfig(): AiConfigSummary | null {
  return useSyncExternalStore(subscribe, getAiConfig);
}

export async function refreshAiConfig(): Promise<AiConfigSummary> {
  if (inFlight) return inFlight;
  const req = api
    .aiConfig()
    .then((summary) => {
      emit(summary);
      return summary;
    })
    .finally(() => {
      if (inFlight === req) inFlight = null;
    });
  inFlight = req;
  return req;
}

export async function saveAiProvider(input: SaveAiProviderInput): Promise<AiConfigSummary> {
  const summary = await api.saveAiProvider(input);
  emit(summary);
  return summary;
}

export async function setAiSelection(provider: AiProvider, model: string): Promise<AiConfigSummary> {
  const summary = await api.setAiSelection(provider, model);
  emit(summary);
  return summary;
}

export async function setAiOptions(options: AiTranslationOptions): Promise<AiConfigSummary> {
  const summary = await api.setAiOptions(options);
  emit(summary);
  return summary;
}

export async function refreshAiModels(provider: AiProvider): Promise<AiConfigSummary> {
  const summary = await api.listAiModels(provider);
  emit(summary);
  return summary;
}

export function testAiProvider(input: TestAiProviderInput): Promise<TestAiProviderResult> {
  return api.testAiProvider(input);
}

export function translateLyricsToKorean(input: TranslateLyricsInput): Promise<TranslateLyricsResult> {
  return api.translateLyricsWithAi(input);
}

/** 번역 요청 뒤에 직접 편집한 줄은 응답으로 덮어쓰지 않는다. */
export function mergeTranslationDraft(
  requested: readonly string[],
  current: readonly string[],
  translated: readonly string[],
): string[] {
  return current.map((value, index) =>
    value !== requested[index] ? value : (translated[index] ?? value).replace(/\r?\n/g, " ").trim(),
  );
}

export function cancelAiTranslation(requestId: string): Promise<boolean> {
  return api.cancelAiTranslation(requestId);
}
