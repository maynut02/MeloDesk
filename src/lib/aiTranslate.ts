import { useSyncExternalStore } from "react";
import { api } from "./api";
import type {
  AiConfigSummary,
  AiModelOption,
  AiProvider,
  AiProviderSummary,
  SaveAiProviderInput,
  TestAiProviderInput,
  TestAiProviderResult,
  TranslateLyricsInput,
  TranslateLyricsResult,
} from "./bridge";

export const AI_PROVIDER_ORDER: readonly AiProvider[] = ["openai", "anthropic", "gemini", "custom"];

export type AiProviderMeta = {
  label: string;
  keyPlaceholder: string;
  modelPlaceholder: string;
  keyOptional?: boolean;
};

export const AI_PROVIDER_META: Record<AiProvider, AiProviderMeta> = {
  openai: {
    label: "OpenAI",
    keyPlaceholder: "sk-…",
    modelPlaceholder: "gpt-4.1-mini",
  },
  anthropic: {
    label: "Claude",
    keyPlaceholder: "sk-ant-…",
    modelPlaceholder: "claude-sonnet-4-5",
  },
  gemini: {
    label: "Gemini",
    keyPlaceholder: "AIza…",
    modelPlaceholder: "gemini-2.5-flash",
  },
  custom: {
    label: "커스텀",
    keyPlaceholder: "API 키 (로컬 서버는 비워도 됨)",
    modelPlaceholder: "deepseek-chat, qwen2.5:14b 등",
    keyOptional: true,
  },
};

/** 프로바이더에서 선택 가능한 모델 목록(추천 · 사용자 지정 · 서버 조회)을 중복 없이 합친다. */
export function getProviderModels(provider: AiProviderSummary): AiModelOption[] {
  const seen = new Set<string>();
  const out: AiModelOption[] = [];

  for (const opt of provider.curatedModels) {
    if (!opt.id || seen.has(opt.id)) continue;
    seen.add(opt.id);
    out.push(opt);
  }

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
    return `${AI_PROVIDER_META[active.provider].label} · ${active.model}`;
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

export function cancelAiTranslation(requestId: string): Promise<boolean> {
  return api.cancelAiTranslation(requestId);
}
