import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  AI_PROVIDER_ORDER,
  DEFAULT_AI_TRANSLATION_OPTIONS,
  formatAiConfigSummary,
  getConfiguredProviders,
  getProviderModels,
  mergeTranslationDraft,
  resolveActiveSelection,
  resolveAiOptions,
  shouldOfferKoreanTranslation,
} from "@/lib/aiTranslate";
import type { AiConfigSummary, AiProvider, AiProviderSummary } from "@/lib/bridge";
import { forall, noShrink } from "./harness";

function makeProvider(
  provider: AiProvider,
  overrides: Partial<AiProviderSummary> = {},
): AiProviderSummary {
  return {
    provider,
    configured: false,
    hasApiKey: false,
    keyHint: null,
    baseUrl: null,
    customModel: null,
    fetchedModels: [],
    ...overrides,
  };
}

describe("aiTranslate.ts property & invariant suite", () => {
  test("AI 응답을 기다리며 고치거나 비운 번역은 그대로 남긴다", () => {
    const requested = ["", "삭제할 번역", "다시 번역", "유지할 번역"];
    const current = ["직접 입력", "", "다시 번역", "유지할 번역"];
    assert.deepEqual(mergeTranslationDraft(requested, current, ["덮기", "복원", " 새\n번역 "]), [
      "직접 입력", "", "새 번역", "유지할 번역",
    ]);
  });

  test("resolveActiveSelection always picks a configured provider when available and null otherwise", () => {
    const modelPool = ["gpt-4.1-mini", "claude-sonnet-4-5", "gemini-2.5-flash", "qwen2.5:14b", ""];
    forall(
      "resolveActiveSelection configured-provider invariant",
      300,
      (rng): AiConfigSummary => {
        const providers = AI_PROVIDER_ORDER.map((provider) => {
          const configured = rng.bool(0.5);
          const fetchedModels = rng.bool(0.6) ? [rng.pick(modelPool.slice(0, 4))] : [];
          const customModel = rng.bool(0.4) ? rng.pick(modelPool) : null;
          return makeProvider(provider, { configured, fetchedModels, customModel });
        });
        return {
          providers,
          selectedProvider: rng.bool(0.7) ? rng.pick(AI_PROVIDER_ORDER) : null,
          selectedModel: rng.bool(0.7) ? rng.pick(modelPool) : null,
          options: DEFAULT_AI_TRANSLATION_OPTIONS,
        };
      },
      noShrink,
      (config) => {
        const configured = getConfiguredProviders(config);
        const resolved = resolveActiveSelection(config);
        if (configured.length === 0) {
          assert.equal(resolved, null);
          return;
        }
        assert.ok(resolved !== null);
        assert.ok(
          configured.some((p) => p.provider === resolved.provider),
          "resolved provider must be configured",
        );
        const anyHasModel = configured.some((p) => getProviderModels(p).length > 0);
        if (anyHasModel && !(config.selectedProvider === resolved.provider && config.selectedModel?.trim())) {
          assert.ok(resolved.model.length > 0, "fallback must pick an available model when any configured provider has one");
        }
      },
    );
  });

  test("getProviderModels deduplicates across custom and fetched without hardcoded defaults", () => {
    assert.deepEqual(getProviderModels(makeProvider("openai", { configured: true })), []);
    forall(
      "getProviderModels unique IDs and custom-first ordering",
      250,
      (rng) => {
        const pool = [
          "gpt-4.1-mini",
          "gpt-4.1",
          "claude-sonnet-4-5",
          "gemini-2.5-flash",
          "qwen2.5:14b",
          "deepseek/deepseek-chat",
        ];
        const fetched = rng.array(() => rng.pick([...pool, "", "   "]), 0, 6);
        const customModel = rng.bool(0.5) ? rng.pick([...pool, ""]) : null;
        return makeProvider(rng.pick(AI_PROVIDER_ORDER), {
          configured: true,
          customModel,
          fetchedModels: fetched,
        });
      },
      noShrink,
      (summary) => {
        const models = getProviderModels(summary);
        const ids = models.map((m) => m.id);
        assert.equal(new Set(ids).size, ids.length, "returned model IDs must be strictly unique");
        for (const m of models) {
          assert.ok(m.id.trim().length > 0, "returned model ID must be non-empty");
          assert.equal(m.label, m.id);
        }
        const trimmedCustom = summary.customModel?.trim();
        if (trimmedCustom) {
          assert.equal(models[0]?.id, trimmedCustom);
        }
      },
    );
  });

  test("resolveActiveSelection & formatAiConfigSummary respect configured providers and fallback cleanly", () => {
    assert.equal(resolveActiveSelection(null), null);
    assert.equal(formatAiConfigSummary(null), "확인 중");

    const emptyConfig: AiConfigSummary = {
      providers: AI_PROVIDER_ORDER.map((p) => makeProvider(p)),
      selectedProvider: null,
      selectedModel: null,
      options: DEFAULT_AI_TRANSLATION_OPTIONS,
    };
    assert.equal(getConfiguredProviders(emptyConfig).length, 0);
    assert.equal(resolveActiveSelection(emptyConfig), null);
    assert.equal(formatAiConfigSummary(emptyConfig), "미설정");

    // Selected provider cleared -> falls back to remaining configured provider's first fetched model
    const fallbackConfig: AiConfigSummary = {
      providers: [
        makeProvider("openai", { configured: false }),
        makeProvider("anthropic", {
          configured: true,
          hasApiKey: true,
          fetchedModels: ["claude-sonnet-4-5"],
        }),
        makeProvider("gemini", { configured: false }),
        makeProvider("custom", { configured: false }),
      ],
      selectedProvider: "openai",
      selectedModel: "gpt-4.1-mini",
      options: DEFAULT_AI_TRANSLATION_OPTIONS,
    };
    assert.deepEqual(resolveActiveSelection(fallbackConfig), {
      provider: "anthropic",
      model: "claude-sonnet-4-5",
    });
    assert.equal(formatAiConfigSummary(fallbackConfig), "Claude, claude-sonnet-4-5");
    assert.equal(
      formatAiConfigSummary({
        ...fallbackConfig,
        options: { style: "faithful", speechLevel: "polite", polish: true },
      }),
      "Claude, claude-sonnet-4-5, 2단계",
    );
    assert.deepEqual(resolveAiOptions(null), DEFAULT_AI_TRANSLATION_OPTIONS);
    assert.deepEqual(
      resolveAiOptions({
        ...fallbackConfig,
        options: { style: "faithful", speechLevel: "casual", polish: true },
      }),
      { style: "faithful", speechLevel: "casual", polish: true },
    );

    // Custom provider configured with URL only (no model yet) -> returns empty model & count summary
    const customNoModel: AiConfigSummary = {
      providers: [
        makeProvider("openai"),
        makeProvider("anthropic"),
        makeProvider("gemini"),
        makeProvider("custom", { configured: true, baseUrl: "http://localhost:11434/v1" }),
      ],
      selectedProvider: "custom",
      selectedModel: null,
      options: DEFAULT_AI_TRANSLATION_OPTIONS,
    };
    assert.deepEqual(resolveActiveSelection(customNoModel), {
      provider: "custom",
      model: "",
    });
    assert.equal(formatAiConfigSummary(customNoModel), "1개 연결됨");
  });

  test("shouldOfferKoreanTranslation hides Korean/empty lyrics and shows foreign lyrics", () => {
    // Empty and symbol-only lyrics -> hide
    assert.equal(shouldOfferKoreanTranslation([]), false);
    assert.equal(shouldOfferKoreanTranslation([{ text: "♪ ♫ ... !?" }, { text: "   12345  " }]), false);

    // Pure Korean ballad -> hide
    assert.equal(
      shouldOfferKoreanTranslation([
        { text: "이 밤 그날의 반딧불을" },
        { text: "당신의 창 가까이 보낼게요" },
      ]),
      false,
    );

    // K-pop with English chorus (weighted Hangul >= 50%) -> hide
    assert.equal(
      shouldOfferKoreanTranslation([
        { text: "Super shy, super shy" },
        { text: "기다려 봐 내 맘이 떨려 지금 바로" },
        { text: "너의 눈빛이 나를 흔들어 놓아" },
      ]),
      false,
    );

    // English pop -> show
    assert.equal(
      shouldOfferKoreanTranslation([
        { text: "I've been tryna call" },
        { text: "I've been on my own for long enough" },
      ]),
      true,
    );

    // Japanese song -> show
    assert.equal(
      shouldOfferKoreanTranslation([
        { text: "澄んだ無色透明で" },
        { text: "風のように駆け抜けた" },
      ]),
      true,
    );

    // Mostly English song with one brief Korean line -> show
    assert.equal(
      shouldOfferKoreanTranslation([
        { text: "Dancing under neon lights all through the night" },
        { text: "Never gonna let you go, hold me tight" },
        { text: "서울의 밤" },
      ]),
      true,
    );

    // Property: pure Hangul lines never offer Korean translation; pure Latin/Japanese letter lines always do
    const hangulChars = "가나다라마바사아자차카타파하사랑별밤하늘노래";
    const latinChars = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const japaneseChars = "あいうえおかきくけこアイウエオ漢字夜空風光";
    forall(
      "pure script polarity",
      200,
      (rng) => ({
        ko: rng.string(hangulChars, 1, 24),
        en: rng.string(latinChars, 1, 24),
        ja: rng.string(japaneseChars, 1, 24),
      }),
      noShrink,
      ({ ko, en, ja }) => {
        assert.equal(shouldOfferKoreanTranslation([{ text: ko }]), false);
        assert.equal(shouldOfferKoreanTranslation([{ text: en }]), true);
        assert.equal(shouldOfferKoreanTranslation([{ text: ja }]), true);
      },
    );
  });
});
