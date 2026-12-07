import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  AI_PROVIDER_ORDER,
  formatAiConfigSummary,
  getConfiguredProviders,
  getProviderModels,
  resolveActiveSelection,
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
    curatedModels: [],
    fetchedModels: [],
    ...overrides,
  };
}

describe("aiTranslate.ts property & invariant suite", () => {
  test("resolveActiveSelection always picks a configured provider when available and null otherwise", () => {
    const modelPool = ["gpt-4.1-mini", "claude-sonnet-4-5", "gemini-2.5-flash", "qwen2.5:14b", ""];
    forall(
      "resolveActiveSelection configured-provider invariant",
      300,
      (rng): AiConfigSummary => {
        const providers = AI_PROVIDER_ORDER.map((provider) => {
          const configured = rng.bool(0.5);
          const curatedModels = rng.bool(0.6)
            ? [{ id: rng.pick(modelPool.slice(0, 4)), label: "Curated" }]
            : [];
          const customModel = rng.bool(0.4) ? rng.pick(modelPool) : null;
          return makeProvider(provider, { configured, curatedModels, customModel });
        });
        return {
          providers,
          selectedProvider: rng.bool(0.7) ? rng.pick(AI_PROVIDER_ORDER) : null,
          selectedModel: rng.bool(0.7) ? rng.pick(modelPool) : null,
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

  test("getProviderModels deduplicates across curated, custom, and fetched while preserving curated metadata", () => {
    forall(
      "getProviderModels unique IDs and metadata preservation",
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
        const curated = rng.array(
          () => {
            const id = rng.pick(pool);
            return { id, label: `Curated ${id}`, recommended: rng.bool(0.4) };
          },
          0,
          4,
        );
        const fetched = rng.array(() => rng.pick([...pool, "", "   "]), 0, 6);
        const customModel = rng.bool(0.5) ? rng.pick([...pool, ""]) : null;
        return makeProvider(rng.pick(AI_PROVIDER_ORDER), {
          configured: true,
          curatedModels: curated,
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
        }
        // First curated occurrence keeps its curated label
        const firstCurated = summary.curatedModels.find((c) => c.id.length > 0);
        if (firstCurated) {
          const found = models.find((m) => m.id === firstCurated.id);
          assert.ok(found);
          assert.equal(found.label, firstCurated.label);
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
    };
    assert.equal(getConfiguredProviders(emptyConfig).length, 0);
    assert.equal(resolveActiveSelection(emptyConfig), null);
    assert.equal(formatAiConfigSummary(emptyConfig), "미설정");

    // Selected provider cleared -> falls back to remaining configured provider's first model
    const fallbackConfig: AiConfigSummary = {
      providers: [
        makeProvider("openai", { configured: false }),
        makeProvider("anthropic", {
          configured: true,
          hasApiKey: true,
          curatedModels: [{ id: "claude-sonnet-4-5", label: "Claude Sonnet 4.5", recommended: true }],
        }),
        makeProvider("gemini", { configured: false }),
        makeProvider("custom", { configured: false }),
      ],
      selectedProvider: "openai",
      selectedModel: "gpt-4.1-mini",
    };
    assert.deepEqual(resolveActiveSelection(fallbackConfig), {
      provider: "anthropic",
      model: "claude-sonnet-4-5",
    });
    assert.equal(formatAiConfigSummary(fallbackConfig), "Claude · claude-sonnet-4-5");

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
    };
    assert.deepEqual(resolveActiveSelection(customNoModel), {
      provider: "custom",
      model: "",
    });
    assert.equal(formatAiConfigSummary(customNoModel), "1개 연결됨");
  });
});
