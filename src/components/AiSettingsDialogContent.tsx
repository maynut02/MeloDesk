import { useEffect, useId, useMemo, useRef, useState } from "react";
import button from "@/components/Button.module.css";
import { Dialog, DialogFooter, DialogList } from "@/components/Dialog";
import { CheckIcon, EyeIcon, EyeOffIcon, RefreshIcon } from "@/components/icons";
import { SegmentedTabs, type TabOption } from "@/components/SegmentedTabs";
import {
  AI_PROVIDER_META,
  AI_PROVIDER_ORDER,
  getProviderModels,
  refreshAiConfig,
  refreshAiModels,
  resolveActiveSelection,
  saveAiProvider,
  setAiSelection,
  testAiProvider,
  useAiConfig,
} from "@/lib/aiTranslate";
import { apiErrorMessage } from "@/lib/api";
import type { AiConfigSummary, AiModelOption, AiProvider, AiProviderSummary } from "@/lib/bridge";
import { showToast } from "@/lib/toast";
import styles from "./AiSettingsDialog.module.css";

const PROVIDER_TABS: readonly TabOption<AiProvider>[] = AI_PROVIDER_ORDER.map((provider) => ({
  value: provider,
  label: AI_PROVIDER_META[provider].label,
}));

type ProviderDraft = {
  apiKeyInput: string;
  clearKey: boolean;
  baseUrl: string;
  customModel: string;
  touchedBaseUrl: boolean;
  touchedCustomModel: boolean;
};

type TestFeedback = {
  ok: boolean;
  message: string;
};

function emptyDraft(): ProviderDraft {
  return {
    apiKeyInput: "",
    clearKey: false,
    baseUrl: "",
    customModel: "",
    touchedBaseUrl: false,
    touchedCustomModel: false,
  };
}

function initialDrafts(config: AiConfigSummary | null): Record<AiProvider, ProviderDraft> {
  const result: Record<AiProvider, ProviderDraft> = {
    openai: emptyDraft(),
    anthropic: emptyDraft(),
    gemini: emptyDraft(),
    custom: emptyDraft(),
  };
  if (!config) return result;
  for (const entry of config.providers) {
    result[entry.provider] = {
      apiKeyInput: "",
      clearKey: false,
      baseUrl: entry.baseUrl ?? "",
      customModel: entry.customModel ?? "",
      touchedBaseUrl: false,
      touchedCustomModel: false,
    };
  }
  return result;
}

function findSummary(config: AiConfigSummary | null, provider: AiProvider): AiProviderSummary {
  const existing = config?.providers.find((p) => p.provider === provider);
  if (existing) return existing;
  return {
    provider,
    configured: false,
    hasApiKey: false,
    keyHint: null,
    baseUrl: null,
    customModel: null,
    curatedModels: [],
    fetchedModels: [],
  };
}

function isProviderDraftDirty(draft: ProviderDraft, summary: AiProviderSummary): boolean {
  if (draft.apiKeyInput.trim().length > 0) return true;
  if (draft.clearKey && summary.hasApiKey) return true;
  if (summary.provider === "custom" && draft.touchedBaseUrl && draft.baseUrl.trim() !== (summary.baseUrl ?? "")) {
    return true;
  }
  if (draft.touchedCustomModel && draft.customModel.trim() !== (summary.customModel ?? "")) {
    return true;
  }
  return false;
}

function isDraftConfigured(provider: AiProvider, draft: ProviderDraft, summary: AiProviderSummary): boolean {
  if (provider === "custom") {
    const effectiveUrl = draft.touchedBaseUrl ? draft.baseUrl.trim() : (summary.baseUrl ?? "").trim();
    return effectiveUrl.length > 0;
  }
  if (draft.apiKeyInput.trim().length > 0) return true;
  if (draft.clearKey) return false;
  return summary.hasApiKey;
}

export function AiSettingsDialogContent({ open, onClose }: { open: boolean; onClose: () => void }) {
  return (
    <Dialog open={open} onClose={onClose} title="AI 번역 설정" wide>
      <AiSettingsEditor onSaved={onClose} />
    </Dialog>
  );
}

function AiSettingsEditor({ onSaved }: { onSaved: () => void }) {
  const config = useAiConfig();
  const tabsId = useId();
  const keyInputId = useId();
  const urlInputId = useId();

  useEffect(() => {
    void refreshAiConfig().catch(() => {});
  }, []);

  const initialActive = useMemo(() => resolveActiveSelection(config), [config]);
  const [tab, setTab] = useState<AiProvider>(() => initialActive?.provider ?? "openai");
  const [enter, setEnter] = useState<"forward" | "back">();
  const [drafts, setDrafts] = useState<Record<AiProvider, ProviderDraft>>(() => initialDrafts(config));
  const [showKey, setShowKey] = useState(false);
  const [selectedChoice, setSelectedChoice] = useState<{ provider: AiProvider; model: string } | null>(
    () => initialActive,
  );
  const [selectionTouched, setSelectionTouched] = useState(false);
  const customInputRef = useRef<HTMLInputElement>(null);
  const [customEditingTab, setCustomEditingTab] = useState<AiProvider | null>(null);
  const [previewModels, setPreviewModels] = useState<Partial<Record<AiProvider, string[]>>>({});
  const [testing, setTesting] = useState(false);
  const [refreshingModels, setRefreshingModels] = useState(false);
  const [feedback, setFeedback] = useState<Partial<Record<AiProvider, TestFeedback>>>({});
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  // config가 비동기로 처음 도착했을 때 아직 손대지 않은 기본 선택을 맞춰 준다.
  const effectiveSelection = selectionTouched ? selectedChoice : initialActive;

  const summary = findSummary(config, tab);
  const draft = drafts[tab];
  const meta = AI_PROVIDER_META[tab];

  const effectiveBaseUrl = draft.touchedBaseUrl ? draft.baseUrl : (summary.baseUrl ?? "");
  const effectiveCustomModel = draft.touchedCustomModel ? draft.customModel : (summary.customModel ?? "");
  const tabConfigured = isDraftConfigured(tab, draft, summary);

  const listedModels: AiModelOption[] = useMemo(() => {
    const merged: AiProviderSummary = {
      ...summary,
      customModel: null,
      fetchedModels: previewModels[tab] ?? summary.fetchedModels,
    };
    return getProviderModels(merged);
  }, [summary, previewModels, tab]);

  const updateDraft = (provider: AiProvider, patch: Partial<ProviderDraft>) => {
    setDrafts((prev) => ({
      ...prev,
      [provider]: { ...prev[provider], ...patch },
    }));
    setSaveError(null);
  };

  const dirtyProviders = useMemo(
    () => AI_PROVIDER_ORDER.filter((p) => isProviderDraftDirty(drafts[p], findSummary(config, p))),
    [drafts, config],
  );

  const selectionDirty = useMemo(() => {
    if (!selectionTouched || !selectedChoice) return false;
    const savedProvider = config?.selectedProvider ?? null;
    const savedModel = config?.selectedModel ?? null;
    return selectedChoice.provider !== savedProvider || selectedChoice.model !== savedModel;
  }, [selectionTouched, selectedChoice, config]);

  const anyDirty = dirtyProviders.length > 0 || selectionDirty;

  const configuredCount = useMemo(
    () => AI_PROVIDER_ORDER.filter((p) => isDraftConfigured(p, drafts[p], findSummary(config, p))).length,
    [drafts, config],
  );

  const runTest = async (isModelRefresh: boolean) => {
    if (testing || refreshingModels) return;
    if (isModelRefresh) setRefreshingModels(true);
    else setTesting(true);
    setFeedback((prev) => ({ ...prev, [tab]: undefined }));
    setSaveError(null);

    try {
      const hasDraftCreds =
        draft.apiKeyInput.trim().length > 0 ||
        (tab === "custom" && draft.touchedBaseUrl && draft.baseUrl.trim() !== (summary.baseUrl ?? ""));

      if (isModelRefresh && !hasDraftCreds && summary.configured && !draft.clearKey) {
        const updated = await refreshAiModels(tab);
        const refreshed = updated.providers.find((p) => p.provider === tab);
        const count = refreshed?.fetchedModels.length ?? 0;
        setPreviewModels((prev) => ({ ...prev, [tab]: undefined }));
        setFeedback((prev) => ({
          ...prev,
          [tab]: { ok: true, message: count > 0 ? `모델 ${count}개를 불러왔습니다` : "연결됨" },
        }));
      } else {
        const result = await testAiProvider({
          provider: tab,
          apiKey: draft.apiKeyInput.trim() || undefined,
          baseUrl: tab === "custom" ? effectiveBaseUrl.trim() || undefined : undefined,
        });
        setPreviewModels((prev) => ({ ...prev, [tab]: result.models }));
        setFeedback((prev) => ({
          ...prev,
          [tab]: {
            ok: true,
            message: result.modelCount > 0 ? `연결됨 · 모델 ${result.modelCount}개` : "연결됨",
          },
        }));
      }
    } catch (error) {
      setFeedback((prev) => ({
        ...prev,
        [tab]: {
          ok: false,
          message: apiErrorMessage(error, "연결 테스트에 실패했습니다."),
        },
      }));
    } finally {
      setTesting(false);
      setRefreshingModels(false);
    }
  };

  const handleSave = async () => {
    if (!anyDirty || saving) return;
    setSaving(true);
    setSaveError(null);

    try {
      let latest = config;
      for (const provider of dirtyProviders) {
        const d = drafts[provider];
        const s = findSummary(latest, provider);
        const apiKey = d.apiKeyInput.trim()
          ? d.apiKeyInput.trim()
          : d.clearKey && s.hasApiKey
            ? ""
            : undefined;
        const baseUrl =
          provider === "custom" && d.touchedBaseUrl ? d.baseUrl.trim() : undefined;
        const customModel = d.touchedCustomModel ? d.customModel.trim() : undefined;
        const selectAsDefault = effectiveSelection?.provider === provider;
        const activeModel = selectAsDefault ? effectiveSelection.model || undefined : undefined;

        latest = await saveAiProvider({
          provider,
          apiKey,
          baseUrl,
          customModel,
          selectAsDefault,
          activeModel,
        });
      }

      if (
        selectionDirty &&
        selectedChoice &&
        selectedChoice.model.trim() &&
        (latest?.selectedProvider !== selectedChoice.provider ||
          latest?.selectedModel !== selectedChoice.model.trim())
      ) {
        const target = latest?.providers.find((p) => p.provider === selectedChoice.provider);
        if (target?.configured) {
          await setAiSelection(selectedChoice.provider, selectedChoice.model.trim());
        }
      }

      showToast("AI 번역 설정이 저장되었습니다");
      onSaved();
    } catch (error) {
      setSaveError(apiErrorMessage(error, "설정을 저장하지 못했습니다."));
    } finally {
      setSaving(false);
    }
  };

  const selectModel = (modelId: string) => {
    const trimmed = modelId.trim();
    if (!trimmed) return;
    setSelectionTouched(true);
    setSelectedChoice({ provider: tab, model: trimmed });
    setSaveError(null);
  };

  const selectListedModel = (modelId: string) => {
    setCustomEditingTab(null);
    selectModel(modelId);
  };

  const activateCustomModel = () => {
    setCustomEditingTab(tab);
    if (effectiveCustomModel.trim()) {
      selectModel(effectiveCustomModel);
    }
    requestAnimationFrame(() => {
      const input = customInputRef.current;
      if (!input) return;
      input.scrollIntoView({ block: "nearest" });
      input.focus();
    });
  };

  const tabFeedback = feedback[tab];
  const activeModelForTab = effectiveSelection?.provider === tab ? effectiveSelection.model : null;
  const activeIsListed =
    activeModelForTab !== null && listedModels.some((option) => option.id === activeModelForTab);
  const isCustomSelected =
    customEditingTab === tab ||
    (customEditingTab === null && activeModelForTab !== null && !activeIsListed);
  const showCustomInput = isCustomSelected || listedModels.length === 0;
  const trimmedCustomModel = effectiveCustomModel.trim();

  return (
    <>
      <SegmentedTabs
        options={PROVIDER_TABS}
        value={tab}
        label="AI 프로바이더"
        idPrefix={tabsId}
        className={styles.tabs}
        onChange={(next, direction) => {
          setEnter(direction);
          setTab(next);
          setShowKey(false);
        }}
      />

      <div
        role="tabpanel"
        id={`${tabsId}-${tab}-panel`}
        aria-labelledby={`${tabsId}-${tab}`}
        className={styles.panel}
        data-enter={enter}
      >
        <div className={styles.providerHeader}>
          <div className={styles.providerTitleRow}>
            <span className={styles.providerName}>{meta.label}</span>
            <span className={styles.statusBadge} data-configured={tabConfigured || undefined}>
              {tabConfigured ? "연결됨" : "미설정"}
            </span>
          </div>
          <button
            type="button"
            className={`${button.pill} ${button.quiet} ${styles.compactPill}`}
            disabled={testing || refreshingModels || !tabConfigured}
            onClick={() => void runTest(false)}
          >
            {testing ? "확인 중…" : "연결 테스트"}
          </button>
        </div>

        <div className={styles.fields}>
          {tab === "custom" ? (
            <div className={styles.fieldGroup}>
              <label className={styles.fieldLabel} htmlFor={urlInputId}>
                API 주소 (OpenAI 호환 Base URL)
              </label>
              <input
                id={urlInputId}
                type="url"
                className={styles.input}
                value={effectiveBaseUrl}
                placeholder="https://openrouter.ai/api/v1 또는 http://localhost:11434/v1"
                spellCheck={false}
                autoComplete="off"
                onChange={(event) =>
                  updateDraft("custom", { baseUrl: event.target.value, touchedBaseUrl: true })
                }
              />
            </div>
          ) : null}

          <div className={styles.fieldGroup}>
            <div className={styles.fieldLabelRow}>
              <label className={styles.fieldLabel} htmlFor={keyInputId}>
                {meta.keyOptional ? "API 키 (선택)" : "API 키"}
              </label>
              {summary.hasApiKey ? (
                <button
                  type="button"
                  className={styles.textAction}
                  data-danger={!draft.clearKey || undefined}
                  onClick={() =>
                    updateDraft(tab, {
                      clearKey: !draft.clearKey,
                      apiKeyInput: "",
                    })
                  }
                >
                  {draft.clearKey ? "삭제 취소" : `키 삭제 (${summary.keyHint ?? "저장됨"})`}
                </button>
              ) : null}
            </div>
            <div className={styles.inputBox}>
              <input
                id={keyInputId}
                type={showKey ? "text" : "password"}
                className={styles.inputInner}
                value={draft.apiKeyInput}
                placeholder={
                  draft.clearKey
                    ? "저장 시 기존 API 키가 삭제됩니다"
                    : summary.hasApiKey
                      ? "새로운 키로 교체"
                      : meta.keyPlaceholder
                }
                spellCheck={false}
                autoComplete="off"
                onChange={(event) =>
                  updateDraft(tab, { apiKeyInput: event.target.value, clearKey: false })
                }
              />
              <button
                type="button"
                className={`${button.icon} ${button.muted} ${styles.eyeButton}`}
                aria-label={showKey ? "API 키 숨기기" : "API 키 표시"}
                aria-pressed={showKey}
                onClick={() => setShowKey((prev) => !prev)}
              >
                {showKey ? <EyeOffIcon /> : <EyeIcon />}
              </button>
            </div>
          </div>
        </div>

        {tabFeedback ? (
          <p className={styles.feedback} data-ok={tabFeedback.ok || undefined} role={tabFeedback.ok ? "status" : "alert"}>
            {tabFeedback.message}
          </p>
        ) : null}

        <div className={styles.modelsHead}>
          <span className={styles.fieldLabel}>모델 목록</span>
          <button
            type="button"
            className={`${button.pill} ${button.quiet} ${styles.refreshButton}`}
            disabled={testing || refreshingModels || !tabConfigured}
            onClick={() => void runTest(true)}
          >
            <RefreshIcon />
            {refreshingModels ? "불러오는 중…" : "목록 새로고침"}
          </button>
        </div>

        <DialogList>
          <div role="radiogroup" aria-label={`${meta.label} 모델 목록`} className={styles.modelList}>
            {listedModels.map((option) => {
              const checked = !isCustomSelected && activeModelForTab === option.id;
              return (
                <button
                  key={option.id}
                  type="button"
                  role="radio"
                  aria-checked={checked}
                  className={styles.modelRow}
                  onClick={() => selectListedModel(option.id)}
                >
                  <span className={styles.modelInfo}>
                    <span className={styles.modelLabel}>{option.label}</span>
                    {option.label !== option.id ? <span className={styles.modelId}>{option.id}</span> : null}
                  </span>
                  {option.recommended ? <span className={styles.recommendedBadge}>추천</span> : null}
                  {checked ? <CheckIcon className={styles.checkIcon} /> : null}
                </button>
              );
            })}

            <div className={styles.customModelCard} data-checked={isCustomSelected || undefined}>
              <button
                type="button"
                role="radio"
                aria-checked={isCustomSelected}
                className={styles.customModelHeader}
                onClick={activateCustomModel}
              >
                <span className={styles.modelInfo}>
                  <span className={styles.modelLabel}>직접 입력</span>
                  {!showCustomInput ? (
                    trimmedCustomModel ? (
                      <span className={styles.modelId}>{trimmedCustomModel}</span>
                    ) : (
                      <span className={styles.customModelHint}>목록에 없는 모델 ID 지정</span>
                    )
                  ) : null}
                </span>
                {isCustomSelected ? <CheckIcon className={styles.checkIcon} /> : null}
              </button>

              {showCustomInput ? (
                <div className={styles.customModelBody}>
                  <input
                    ref={customInputRef}
                    type="text"
                    className={styles.customModelInput}
                    aria-label="직접 모델 ID 입력"
                    value={effectiveCustomModel}
                    placeholder={meta.modelPlaceholder}
                    spellCheck={false}
                    autoComplete="off"
                    onFocus={() => {
                      setCustomEditingTab(tab);
                      if (effectiveCustomModel.trim()) {
                        selectModel(effectiveCustomModel);
                      }
                    }}
                    onChange={(event) => {
                      const value = event.target.value;
                      updateDraft(tab, { customModel: value, touchedCustomModel: true });
                      setCustomEditingTab(tab);
                      const trimmed = value.trim();
                      if (trimmed) {
                        selectModel(trimmed);
                      } else if (activeModelForTab !== null && !activeIsListed) {
                        setSelectionTouched(true);
                        setSelectedChoice({ provider: tab, model: "" });
                      }
                    }}
                  />
                </div>
              ) : null}
            </div>
          </div>
        </DialogList>
      </div>

      <DialogFooter
        error={saveError}
        status={configuredCount > 0 ? `${configuredCount}개 연결됨` : undefined}
        saving={saving}
        disabled={!anyDirty}
        onSave={() => void handleSave()}
        unsaved={anyDirty ? "저장하지 않은 AI 설정이 있습니다." : undefined}
      />
    </>
  );
}
