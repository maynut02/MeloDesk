import { useEffect, useId, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent } from "react";
import button from "@/components/Button.module.css";
import { Dialog, DialogFooter, DialogList } from "@/components/Dialog";
import { CheckIcon, EyeIcon, EyeOffIcon, RefreshIcon } from "@/components/icons";
import scrollFade from "@/components/ScrollFade.module.css";
import {
  AI_PROVIDER_META,
  AI_PROVIDER_ORDER,
  getProviderModels,
  refreshAiConfig,
  refreshAiModels,
  resolveActiveSelection,
  resolveAiOptions,
  saveAiProvider,
  setAiOptions,
  setAiSelection,
  SPEECH_LEVEL_OPTIONS,
  testAiProvider,
  TRANSLATION_STYLE_OPTIONS,
  useAiConfig,
} from "@/lib/aiTranslate";
import { apiErrorMessage } from "@/lib/api";
import type {
  AiConfigSummary,
  AiModelOption,
  AiProvider,
  AiProviderSummary,
  AiTranslationOptions,
  SpeechLevel,
  TranslationStyle,
} from "@/lib/bridge";
import { showToast } from "@/lib/toast";
import styles from "./AiSettingsDialog.module.css";

type SettingsNav = AiProvider | "quality";

const NAV_ORDER: readonly SettingsNav[] = [...AI_PROVIDER_ORDER, "quality"];

const STYLE_DESCRIPTIONS: Record<TranslationStyle, string> = {
  natural: "감정과 운율을 살린 자연스러운 한국어 가사로 다듬습니다.",
  faithful: "원문의 단어와 이미지·구조를 최대한 충실하게 옮깁니다.",
};

const SPEECH_DESCRIPTIONS: Record<SpeechLevel, string> = {
  auto: "원문 어조에 맞춰 반말 또는 해요체 하나로 끝까지 통일합니다.",
  casual: "곡 전체를 자연스러운 반말(~해, ~거야)로 통일합니다.",
  polite: "곡 전체를 부드러운 해요체(~해요, ~거예요)로 통일합니다.",
};

function previewTranslation(options: AiTranslationOptions): string {
  const polite = options.speechLevel === "polite";
  if (options.style === "faithful") {
    return polite ? "내가 바라는 모습대로예요 (마지막으로)" : "내가 바라는 모습대로야 (마지막으로)";
  }
  return polite ? "내가 바라는 대로예요 (마지막으로)" : "내가 바라는 대로 (마지막으로)";
}

function formatQualitySubtitle(options: AiTranslationOptions): string {
  const styleLabel = options.style === "natural" ? "의역" : "충실";
  const speechLabel = options.speechLevel === "auto" ? "자동" : options.speechLevel === "casual" ? "반말" : "해요체";
  return options.polish ? `${styleLabel} · ${speechLabel} · 2단계` : `${styleLabel} · ${speechLabel}`;
}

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

function compactUrlDisplay(raw: string): string {
  try {
    const parsed = new URL(raw);
    return `${parsed.host}${parsed.pathname === "/" ? "" : parsed.pathname}`;
  } catch {
    return raw;
  }
}

export function AiSettingsDialogContent({ open, onClose }: { open: boolean; onClose: () => void }) {
  return (
    <Dialog open={open} onClose={onClose} title="AI 번역 설정" split>
      <AiSettingsEditor onSaved={onClose} />
    </Dialog>
  );
}

function AiSettingsEditor({ onSaved }: { onSaved: () => void }) {
  const config = useAiConfig();
  const navId = useId();
  const keyInputId = useId();
  const urlInputId = useId();

  useEffect(() => {
    void refreshAiConfig().catch(() => {});
  }, []);

  const initialActive = useMemo(() => resolveActiveSelection(config), [config]);
  const [nav, setNav] = useState<SettingsNav>(() => initialActive?.provider ?? "openai");
  const navButtonsRef = useRef<(HTMLButtonElement | null)[]>([]);
  const keyInputRef = useRef<HTMLInputElement>(null);
  const urlInputRef = useRef<HTMLInputElement>(null);
  const customInputRef = useRef<HTMLInputElement>(null);

  const [drafts, setDrafts] = useState<Record<AiProvider, ProviderDraft>>(() => initialDrafts(config));
  const [showKey, setShowKey] = useState(false);
  const [editingKeyTab, setEditingKeyTab] = useState<AiProvider | null>(null);
  const [selectedChoice, setSelectedChoice] = useState<{ provider: AiProvider; model: string } | null>(
    () => initialActive,
  );
  const [selectionTouched, setSelectionTouched] = useState(false);
  const [optionsDraft, setOptionsDraft] = useState<AiTranslationOptions | null>(null);
  const [customEditingTab, setCustomEditingTab] = useState<AiProvider | null>(null);
  const [previewModels, setPreviewModels] = useState<Partial<Record<AiProvider, string[]>>>({});
  const [testing, setTesting] = useState(false);
  const [refreshingModels, setRefreshingModels] = useState(false);
  const [feedback, setFeedback] = useState<Partial<Record<AiProvider, TestFeedback>>>({});
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  // config가 비동기로 처음 도착했을 때 아직 손대지 않은 기본 선택·옵션을 맞춰 준다.
  const effectiveSelection = selectionTouched ? selectedChoice : initialActive;
  const savedOptions = useMemo(() => resolveAiOptions(config), [config]);
  const effectiveOptions = optionsDraft ?? savedOptions;

  const activeProvider: AiProvider = nav === "quality" ? (effectiveSelection?.provider ?? "openai") : nav;
  const summary = findSummary(config, activeProvider);
  const draft = drafts[activeProvider];
  const meta = AI_PROVIDER_META[activeProvider];

  const effectiveBaseUrl = draft.touchedBaseUrl ? draft.baseUrl : (summary.baseUrl ?? "");
  const tabConfigured = isDraftConfigured(activeProvider, draft, summary);

  const listedModels: AiModelOption[] = useMemo(() => {
    const merged: AiProviderSummary = {
      ...summary,
      customModel: null,
      fetchedModels: previewModels[activeProvider] ?? summary.fetchedModels,
    };
    return getProviderModels(merged);
  }, [summary, previewModels, activeProvider]);

  const activeModelForTab =
    effectiveSelection?.provider === activeProvider && effectiveSelection.model.trim()
      ? effectiveSelection.model.trim()
      : null;
  const activeIsListed =
    activeModelForTab !== null && listedModels.some((option) => option.id === activeModelForTab);
  const effectiveCustomModel = draft.touchedCustomModel
    ? draft.customModel
    : (summary.customModel ?? (activeModelForTab && !activeIsListed ? activeModelForTab : ""));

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

  const optionsDirty = useMemo(() => {
    if (!optionsDraft) return false;
    return (
      optionsDraft.style !== savedOptions.style ||
      optionsDraft.speechLevel !== savedOptions.speechLevel ||
      optionsDraft.polish !== savedOptions.polish
    );
  }, [optionsDraft, savedOptions]);

  const anyDirty = dirtyProviders.length > 0 || selectionDirty || optionsDirty;

  const updateOptions = (patch: Partial<AiTranslationOptions>) => {
    setOptionsDraft((prev) => ({ ...(prev ?? savedOptions), ...patch }));
    setSaveError(null);
  };

  const configuredCount = useMemo(
    () => AI_PROVIDER_ORDER.filter((p) => isDraftConfigured(p, drafts[p], findSummary(config, p))).length,
    [drafts, config],
  );

  const switchNav = (next: SettingsNav, focus = false) => {
    setNav(next);
    setShowKey(false);
    if (focus) {
      const idx = NAV_ORDER.indexOf(next);
      if (idx >= 0) navButtonsRef.current[idx]?.focus();
    }
  };

  const handleNavKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const currentIndex = NAV_ORDER.indexOf(nav);
    let nextIndex: number | null = null;
    if (event.key === "ArrowDown" || event.key === "ArrowRight") nextIndex = (currentIndex + 1) % NAV_ORDER.length;
    else if (event.key === "ArrowUp" || event.key === "ArrowLeft")
      nextIndex = (currentIndex - 1 + NAV_ORDER.length) % NAV_ORDER.length;
    else if (event.key === "Home") nextIndex = 0;
    else if (event.key === "End") nextIndex = NAV_ORDER.length - 1;
    if (nextIndex === null) return;
    event.preventDefault();
    const target = NAV_ORDER[nextIndex];
    if (target) switchNav(target, true);
  };

  const openKeyEditor = () => {
    setEditingKeyTab(activeProvider);
    setShowKey(false);
    requestAnimationFrame(() => {
      if (activeProvider === "custom") urlInputRef.current?.focus();
      else keyInputRef.current?.focus();
    });
  };

  const closeKeyEditor = () => {
    updateDraft(activeProvider, {
      apiKeyInput: "",
      clearKey: false,
      baseUrl: summary.baseUrl ?? "",
      touchedBaseUrl: false,
    });
    setEditingKeyTab(null);
    setShowKey(false);
  };

  const runTest = async (isModelRefresh: boolean) => {
    if (testing || refreshingModels) return;
    if (isModelRefresh) setRefreshingModels(true);
    else setTesting(true);
    setFeedback((prev) => ({ ...prev, [activeProvider]: undefined }));
    setSaveError(null);

    try {
      const hasDraftCreds =
        draft.apiKeyInput.trim().length > 0 ||
        (activeProvider === "custom" && draft.touchedBaseUrl && draft.baseUrl.trim() !== (summary.baseUrl ?? ""));

      if (isModelRefresh && !hasDraftCreds && summary.configured && !draft.clearKey) {
        const updated = await refreshAiModels(activeProvider);
        const refreshed = updated.providers.find((p) => p.provider === activeProvider);
        const count = refreshed?.fetchedModels.length ?? 0;
        setPreviewModels((prev) => ({ ...prev, [activeProvider]: undefined }));
        setFeedback((prev) => ({
          ...prev,
          [activeProvider]: { ok: true, message: count > 0 ? `모델 ${count}개를 불러왔습니다` : "연결됨" },
        }));
      } else {
        const result = await testAiProvider({
          provider: activeProvider,
          apiKey: draft.apiKeyInput.trim() || undefined,
          baseUrl: activeProvider === "custom" ? effectiveBaseUrl.trim() || undefined : undefined,
        });
        setPreviewModels((prev) => ({ ...prev, [activeProvider]: result.models }));
        if (!hasDraftCreds && summary.configured && !draft.clearKey) {
          void refreshAiConfig().catch(() => {});
        }
        setFeedback((prev) => ({
          ...prev,
          [activeProvider]: {
            ok: true,
            message: result.modelCount > 0 ? `연결됨 · 모델 ${result.modelCount}개` : "연결됨",
          },
        }));
      }
    } catch (error) {
      setFeedback((prev) => ({
        ...prev,
        [activeProvider]: {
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
        const baseUrl = provider === "custom" && d.touchedBaseUrl ? d.baseUrl.trim() : undefined;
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
          fetchedModels: previewModels[provider],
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
          latest = await setAiSelection(selectedChoice.provider, selectedChoice.model.trim());
        }
      }

      if (optionsDirty) {
        await setAiOptions(effectiveOptions);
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
    setSelectedChoice({ provider: activeProvider, model: trimmed });
    setSaveError(null);
  };

  const selectListedModel = (modelId: string) => {
    setCustomEditingTab(null);
    selectModel(modelId);
  };

  const activateCustomModel = () => {
    setCustomEditingTab(activeProvider);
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

  // 이미 연결된 프로바이더는 API 키 입력칸을 1줄 상태 바로 축약해 모델 목록 공간을 넓힌다.
  const showCompactKeyBar =
    editingKeyTab !== activeProvider &&
    !draft.clearKey &&
    draft.apiKeyInput.trim().length === 0 &&
    (activeProvider === "custom"
      ? summary.configured && !draft.touchedBaseUrl
      : summary.hasApiKey);

  const tabFeedback = feedback[activeProvider];
  const isCustomSelected =
    customEditingTab === activeProvider ||
    (customEditingTab === null && activeModelForTab !== null && !activeIsListed);
  const showCustomInput = isCustomSelected || listedModels.length === 0;
  const trimmedCustomModel = effectiveCustomModel.trim();
  const qualitySubtitle = formatQualitySubtitle(effectiveOptions);

  return (
    <div className={styles.splitShell}>
      <aside className={styles.sideRail} aria-label="AI 번역 설정 메뉴">
        <p className={styles.railTitle} aria-hidden="true">
          AI 번역 설정
        </p>

        <div
          role="tablist"
          aria-orientation="vertical"
          aria-label="AI 번역 설정 항목"
          className={styles.railNav}
          onKeyDown={handleNavKeyDown}
        >
          <div className={styles.railGroup}>
            <span className={styles.railGroupLabel} aria-hidden="true">
              프로바이더
            </span>
            {AI_PROVIDER_ORDER.map((provider, idx) => {
              const selected = nav === provider;
              const configured = isDraftConfigured(provider, drafts[provider], findSummary(config, provider));
              return (
                <button
                  key={provider}
                  ref={(node) => {
                    navButtonsRef.current[idx] = node;
                  }}
                  type="button"
                  role="tab"
                  id={`${navId}-${provider}`}
                  aria-selected={selected}
                  aria-controls={`${navId}-${provider}-panel`}
                  tabIndex={selected ? 0 : -1}
                  className={styles.railItem}
                  onClick={() => switchNav(provider)}
                >
                  <span className={styles.railItemLabel}>{AI_PROVIDER_META[provider].label}</span>
                  {configured ? <span className={styles.connDot} aria-label="연결됨" /> : null}
                </button>
              );
            })}
          </div>

          <div className={styles.railDivider} role="separator" />

          <div className={styles.railGroup}>
            <span className={styles.railGroupLabel} aria-hidden="true">
              번역 방식
            </span>
            <button
              ref={(node) => {
                navButtonsRef.current[AI_PROVIDER_ORDER.length] = node;
              }}
              type="button"
              role="tab"
              id={`${navId}-quality`}
              aria-selected={nav === "quality"}
              aria-controls={`${navId}-quality-panel`}
              tabIndex={nav === "quality" ? 0 : -1}
              className={`${styles.railItem} ${styles.railItemStacked}`}
              onClick={() => switchNav("quality")}
            >
              <span className={styles.railItemLabel}>번역 품질</span>
              <span className={styles.railItemSub}>{qualitySubtitle}</span>
            </button>
          </div>
        </div>

        <p className={styles.railFooter}>
          {configuredCount > 0 ? `${configuredCount}개 연결됨` : "연결된 프로바이더 없음"}
        </p>
      </aside>

      <div className={styles.mainPane}>
        {nav === "quality" ? (
          <div
            role="tabpanel"
            id={`${navId}-quality-panel`}
            aria-labelledby={`${navId}-quality`}
            className={styles.paneBody}
          >
            <div className={styles.paneHeader}>
              <h3 className={styles.paneTitle}>번역 품질</h3>
            </div>

            <div className={`${styles.qualityScroll} ${scrollFade.fade}`}>
              <div className={styles.qualityCard}>
                <span className={styles.fieldLabel}>번역 성향</span>
                <SegmentedRadio
                  label="번역 성향"
                  options={TRANSLATION_STYLE_OPTIONS}
                  value={effectiveOptions.style}
                  onChange={(style) => updateOptions({ style })}
                />
                <p className={styles.qualityHint}>{STYLE_DESCRIPTIONS[effectiveOptions.style]}</p>
              </div>

              <div className={styles.qualityCard}>
                <span className={styles.fieldLabel}>말투</span>
                <SegmentedRadio
                  label="번역 말투"
                  options={SPEECH_LEVEL_OPTIONS}
                  value={effectiveOptions.speechLevel}
                  onChange={(speechLevel) => updateOptions({ speechLevel })}
                />
                <p className={styles.qualityHint}>{SPEECH_DESCRIPTIONS[effectiveOptions.speechLevel]}</p>
              </div>

              <button
                type="button"
                role="switch"
                aria-checked={effectiveOptions.polish}
                className={styles.switchRow}
                onClick={() => updateOptions({ polish: !effectiveOptions.polish })}
              >
                <span className={styles.switchText}>
                  <span className={styles.switchTitle}>2단계 고품질 윤문</span>
                  <span className={styles.switchDesc}>초벌 번역 후 어조·어감·괄호 백보컬을 한 번 더 다듬습니다</span>
                </span>
                <span className={styles.switchTrack} aria-hidden="true" />
              </button>

              <div className={styles.previewCard} aria-label="번역 스타일 예시">
                <span className={styles.previewTag}>적용 예시</span>
                <p className={styles.previewSrc}>As I&apos;d like them to be (Last time)</p>
                <p className={styles.previewKo}>{previewTranslation(effectiveOptions)}</p>
              </div>
            </div>
          </div>
        ) : (
          <div
            role="tabpanel"
            id={`${navId}-${activeProvider}-panel`}
            aria-labelledby={`${navId}-${activeProvider}`}
            className={styles.paneBody}
          >
            <div className={styles.paneHeader}>
              <h3 className={styles.paneTitle}>{meta.label}</h3>
              <span className={styles.statusBadge} data-configured={tabConfigured || undefined}>
                {tabConfigured ? "연결됨" : "미설정"}
              </span>
            </div>

            {showCompactKeyBar ? (
              <div className={styles.keyBar}>
                <div className={styles.keyBarInfo}>
                  <span className={styles.keyBarLabel}>{activeProvider === "custom" ? "연결" : "API 키"}</span>
                  <span className={styles.keyBarMask}>
                    {activeProvider === "custom"
                      ? compactUrlDisplay(summary.baseUrl ?? "")
                      : (summary.keyHint ?? "저장됨")}
                  </span>
                </div>
                <div className={styles.keyBarActions}>
                  <button
                    type="button"
                    className={`${button.pill} ${button.quiet} ${styles.compactPill}`}
                    disabled={testing || refreshingModels}
                    onClick={() => void runTest(false)}
                  >
                    {testing ? "확인 중…" : "테스트"}
                  </button>
                  <button
                    type="button"
                    className={`${button.pill} ${button.quiet} ${styles.compactPill}`}
                    disabled={testing || refreshingModels}
                    onClick={openKeyEditor}
                  >
                    {activeProvider === "custom" ? "변경" : "교체"}
                  </button>
                  {summary.hasApiKey ? (
                    <button
                      type="button"
                      className={styles.textAction}
                      data-danger=""
                      disabled={testing || refreshingModels}
                      onClick={() => updateDraft(activeProvider, { clearKey: true, apiKeyInput: "" })}
                    >
                      삭제
                    </button>
                  ) : null}
                </div>
              </div>
            ) : (
              <div className={styles.fields}>
                {activeProvider === "custom" ? (
                  <div className={styles.fieldGroup}>
                    <div className={styles.fieldLabelRow}>
                      <label className={styles.fieldLabel} htmlFor={urlInputId}>
                        API 주소 (OpenAI 호환 Base URL)
                      </label>
                      <div className={styles.fieldActions}>
                        <button
                          type="button"
                          className={`${button.pill} ${button.quiet} ${styles.inlineTestPill}`}
                          disabled={testing || refreshingModels || !tabConfigured}
                          onClick={() => void runTest(false)}
                        >
                          {testing ? "확인 중…" : "연결 테스트"}
                        </button>
                        {summary.configured ? (
                          <button type="button" className={styles.textAction} onClick={closeKeyEditor}>
                            취소
                          </button>
                        ) : null}
                      </div>
                    </div>
                    <input
                      ref={urlInputRef}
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
                    <div className={styles.fieldActions}>
                      {activeProvider !== "custom" ? (
                        <button
                          type="button"
                          className={`${button.pill} ${button.quiet} ${styles.inlineTestPill}`}
                          disabled={testing || refreshingModels || !tabConfigured}
                          onClick={() => void runTest(false)}
                        >
                          {testing ? "확인 중…" : "연결 테스트"}
                        </button>
                      ) : null}
                      {summary.hasApiKey ? (
                        <button
                          type="button"
                          className={styles.textAction}
                          data-danger={!draft.clearKey || undefined}
                          onClick={() =>
                            updateDraft(activeProvider, {
                              clearKey: !draft.clearKey,
                              apiKeyInput: "",
                            })
                          }
                        >
                          {draft.clearKey ? "삭제 취소" : `키 삭제 (${summary.keyHint ?? "저장됨"})`}
                        </button>
                      ) : null}
                      {activeProvider !== "custom" && editingKeyTab === activeProvider && summary.hasApiKey ? (
                        <button type="button" className={styles.textAction} onClick={closeKeyEditor}>
                          취소
                        </button>
                      ) : null}
                    </div>
                  </div>
                  <div className={styles.inputBox}>
                    <input
                      ref={keyInputRef}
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
                        updateDraft(activeProvider, { apiKeyInput: event.target.value, clearKey: false })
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
            )}

            {tabFeedback ? (
              <p
                className={styles.feedback}
                data-ok={tabFeedback.ok || undefined}
                role={tabFeedback.ok ? "status" : "alert"}
              >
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
                {refreshingModels ? "불러오는 중…" : "새로고침"}
              </button>
            </div>

            <DialogList>
              {listedModels.length === 0 ? (
                <p className={styles.modelEmptyHint}>
                  {tabConfigured
                    ? "새로고침을 눌러 사용 가능한 모델을 불러오거나 아래에 직접 입력하세요."
                    : activeProvider === "custom"
                      ? "API 주소를 입력하고 연결 테스트를 누르면 사용 가능한 모델을 불러옵니다."
                      : "API 키를 입력하고 연결 테스트를 누르면 사용 가능한 모델을 불러옵니다."}
                </p>
              ) : null}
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
                        placeholder="모델 ID 입력"
                        spellCheck={false}
                        autoComplete="off"
                        onFocus={() => {
                          setCustomEditingTab(activeProvider);
                          if (effectiveCustomModel.trim()) {
                            selectModel(effectiveCustomModel);
                          }
                        }}
                        onChange={(event) => {
                          const value = event.target.value;
                          updateDraft(activeProvider, { customModel: value, touchedCustomModel: true });
                          setCustomEditingTab(activeProvider);
                          const trimmed = value.trim();
                          if (trimmed) {
                            selectModel(trimmed);
                          } else if (activeModelForTab !== null && !activeIsListed) {
                            setSelectionTouched(true);
                            setSelectedChoice({ provider: activeProvider, model: "" });
                          }
                        }}
                      />
                    </div>
                  ) : null}
                </div>
              </div>
            </DialogList>
          </div>
        )}

        <DialogFooter
          error={saveError}
          saving={saving}
          disabled={!anyDirty}
          onSave={() => void handleSave()}
          unsaved={anyDirty ? "저장하지 않은 AI 설정이 있습니다." : undefined}
        />
      </div>
    </div>
  );
}

function SegmentedRadio<T extends string>({
  options,
  value,
  label,
  onChange,
}: {
  options: readonly { readonly value: T; readonly label: string }[];
  value: T;
  label: string;
  onChange: (next: T) => void;
}) {
  const buttonsRef = useRef<(HTMLButtonElement | null)[]>([]);
  const activeIndex = Math.max(
    0,
    options.findIndex((opt) => opt.value === value),
  );

  const selectAt = (index: number, focus = false) => {
    const target = options[index];
    if (!target || target.value === value) return;
    onChange(target.value);
    if (focus) buttonsRef.current[index]?.focus();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (options.length < 2) return;
    let next: number | null = null;
    if (event.key === "ArrowRight" || event.key === "ArrowDown") next = (activeIndex + 1) % options.length;
    else if (event.key === "ArrowLeft" || event.key === "ArrowUp")
      next = (activeIndex - 1 + options.length) % options.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = options.length - 1;
    if (next === null) return;
    event.preventDefault();
    selectAt(next, true);
  };

  return (
    <div
      role="radiogroup"
      aria-label={label}
      className={styles.segGroup}
      style={{ "--seg-count": options.length, "--seg-index": activeIndex } as CSSProperties}
      onKeyDown={onKeyDown}
    >
      <span className={styles.segIndicator} aria-hidden="true" />
      {options.map((option, index) => {
        const checked = option.value === value;
        return (
          <button
            key={option.value}
            ref={(node) => {
              buttonsRef.current[index] = node;
            }}
            type="button"
            role="radio"
            aria-checked={checked}
            tabIndex={checked ? 0 : -1}
            className={styles.segOption}
            onClick={() => selectAt(index)}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}
