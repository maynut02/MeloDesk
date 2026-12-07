import {
  memo,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { openAiSettingsDialog } from "@/components/AiSettingsDialog";
import button from "@/components/Button.module.css";
import { Dialog, DialogFooter, DialogList } from "@/components/Dialog";
import { CheckIcon, ChevronDownIcon, SettingsIcon, SparklesIcon } from "@/components/icons";
import scrollFade from "@/components/ScrollFade.module.css";
import {
  AI_PROVIDER_META,
  cancelAiTranslation,
  getConfiguredProviders,
  getProviderModels,
  refreshAiConfig,
  resolveActiveSelection,
  resolveAiOptions,
  setAiOptions,
  setAiSelection,
  SPEECH_LEVEL_OPTIONS,
  translateLyricsToKorean,
  TRANSLATION_STYLE_OPTIONS,
  useAiConfig,
} from "@/lib/aiTranslate";
import { api, apiErrorMessage } from "@/lib/api";
import type { AiModelOption, AiProvider, AiTranslationOptions } from "@/lib/bridge";
import { formatTime } from "@/lib/lyrics";
import { shownLyricLines, type Song } from "@/lib/song";
import { showToast } from "@/lib/toast";
import { useDialogMounted, useLyricsMutation, useSongWhileOpen } from "./useSongWhileOpen";
import styles from "./TranslationDialog.module.css";

type Props = { song: Song; open: boolean; onClose: () => void };

type ModelGroup = {
  provider: AiProvider;
  label: string;
  models: AiModelOption[];
};

type ModelChoice = {
  provider: AiProvider;
  model: string;
};

/** 가사 번역 창. 저장된 가사뿐 아니라 YouTube Music 기본 가사도 AI 한국어 번역 및 수동 편집 후 한 번에 저장한다. */
export const TranslationDialog = memo(function TranslationDialog(props: Props) {
  const mounted = useDialogMounted(props.open);
  if (!mounted) return null;
  return <TranslationDialogBody {...props} />;
});

function TranslationDialogBody({ song: playing, open, onClose }: Props) {
  const song = useSongWhileOpen(playing, open);
  const label = song.lines.some((line) => line.translation) ? "번역 수정" : "번역 추가";
  return (
    <Dialog song={song} open={open} onClose={onClose} label={label} wide>
      <TranslationEditor song={song} onSaved={onClose} />
    </Dialog>
  );
}

function TranslationEditor({ song, onSaved }: { song: Song; onSaved: () => void }) {
  const { saving, error: saveError, run } = useLyricsMutation(song.videoId, { onDone: onSaved });
  const idPrefix = useId();
  const fieldsRef = useRef<(HTMLTextAreaElement | null)[]>([]);

  const lines = useMemo(() => shownLyricLines(song), [song]);
  const isDefaultLyrics = song.lines.length === 0 && Boolean(song.musicLyrics);
  const synced = song.lines.length > 0 ? song.lyricsSynced : Boolean(song.musicLyrics?.synced);

  const initial = useMemo(() => lines.map((line) => (line.translation ?? "").trim()), [lines]);
  const [translations, setTranslations] = useState(() => lines.map((line) => line.translation ?? ""));

  const aiConfig = useAiConfig();
  useEffect(() => {
    void refreshAiConfig().catch(() => {});
  }, []);

  const configuredProviders = useMemo(() => getConfiguredProviders(aiConfig), [aiConfig]);
  const modelGroups = useMemo<ModelGroup[]>(
    () =>
      configuredProviders
        .map((entry) => {
          const models = getProviderModels(entry);
          const savedModel =
            aiConfig?.selectedProvider === entry.provider ? aiConfig.selectedModel?.trim() : undefined;
          if (savedModel && !models.some((m) => m.id === savedModel)) {
            models.unshift({ id: savedModel, label: savedModel });
          }
          return {
            provider: entry.provider,
            label: AI_PROVIDER_META[entry.provider].label,
            models,
          };
        })
        .filter((group) => group.models.length > 0),
    [configuredProviders, aiConfig],
  );

  const resolvedDefault = useMemo(() => resolveActiveSelection(aiConfig), [aiConfig]);
  const [pickedModel, setPickedModel] = useState<ModelChoice | null>(null);
  const [pickedOptions, setPickedOptions] = useState<AiTranslationOptions | null>(null);
  const activeOptions = pickedOptions ?? resolveAiOptions(aiConfig);
  const optionsRef = useRef(activeOptions);
  useEffect(() => {
    optionsRef.current = activeOptions;
  }, [activeOptions]);

  const activeChoice = useMemo<ModelChoice | null>(() => {
    const candidate = pickedModel ?? resolvedDefault;
    if (
      candidate &&
      modelGroups.some(
        (group) => group.provider === candidate.provider && group.models.some((m) => m.id === candidate.model),
      )
    ) {
      return candidate;
    }
    const firstGroup = modelGroups[0];
    if (!firstGroup || !firstGroup.models[0]) return null;
    return { provider: firstGroup.provider, model: firstGroup.models[0].id };
  }, [pickedModel, resolvedDefault, modelGroups]);

  const [translating, setTranslating] = useState(false);
  const [aiError, setAiError] = useState<string | null>(null);
  const activeReqIdRef = useRef<string | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      const reqId = activeReqIdRef.current;
      if (reqId) {
        activeReqIdRef.current = null;
        void cancelAiTranslation(reqId).catch(() => {});
      }
    };
  }, []);

  // 창을 닫은 뒤에도 이 편집기는 남아 있다. 그사이 가사를 바꿔 줄 수가 줄었으면 넘치는 줄에는 처음 값이 없다.
  const changed = translations.some((text, index) => text.trim() !== (initial[index] ?? ""));
  const filled = translations.reduce((count, text) => count + (text.trim() ? 1 : 0), 0);

  const setAt = useCallback(
    (index: number, values: string[]) =>
      setTranslations((current) =>
        current.map((text, i) => (i >= index && i < index + values.length ? values[i - index] : text)),
      ),
    [],
  );

  const lineCount = lines.length;
  // 여러 줄을 붙여 넣으면 이 줄부터 한 줄씩 차례로 채운다. 가사 끝을 넘는 줄은 버린다.
  const onPaste = useCallback(
    (index: number, event: ClipboardEvent<HTMLTextAreaElement>) => {
      const pasted = event.clipboardData.getData("text/plain").replace(/\r\n?/g, "\n").replace(/\n+$/, "");
      if (!pasted.includes("\n")) return;
      event.preventDefault();
      const values = pasted.split("\n").map((text) => text.trim()).slice(0, lineCount - index);
      setAt(index, values);
      fieldsRef.current[Math.min(index + values.length, lineCount) - 1]?.focus();
    },
    [lineCount, setAt],
  );

  // 번역은 한 줄이다. Enter는 줄을 바꾸지 않고 다음 줄 칸으로 간다(Shift+Enter는 앞 칸).
  const onKeyDown = useCallback((index: number, event: ReactKeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
    event.preventDefault();
    fieldsRef.current[event.shiftKey ? index - 1 : index + 1]?.focus();
  }, []);

  const onChangeLine = useCallback(
    (index: number, value: string) => setAt(index, [value.replace(/\n/g, " ")]),
    [setAt],
  );

  const registerField = useCallback((index: number, node: HTMLTextAreaElement | null) => {
    fieldsRef.current[index] = node;
  }, []);

  const handleSelectModel = useCallback((next: ModelChoice) => {
    setPickedModel(next);
    setAiError(null);
    void setAiSelection(next.provider, next.model).catch(() => {});
  }, []);

  const handleUpdateOptions = useCallback((patch: Partial<AiTranslationOptions>) => {
    const next: AiTranslationOptions = { ...optionsRef.current, ...patch };
    optionsRef.current = next;
    setPickedOptions(next);
    setAiError(null);
    void setAiOptions(next).catch(() => {});
  }, []);

  const handleAiTranslate = async () => {
    if (translating || !activeChoice || lines.length === 0) return;
    const reqId = `tr-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    activeReqIdRef.current = reqId;
    setTranslating(true);
    setAiError(null);

    try {
      const result = await translateLyricsToKorean({
        provider: activeChoice.provider,
        model: activeChoice.model,
        title: song.title,
        artist: song.artist,
        lines: lines.map((line) => line.text),
        requestId: reqId,
        options: activeOptions,
      });
      if (!mountedRef.current || activeReqIdRef.current !== reqId) return;
      setTranslations(
        lines.map((_, idx) => (result.translations[idx] ?? "").replace(/\r?\n/g, " ").trim()),
      );
      showToast("AI 한국어 번역을 불러왔습니다. 확인 후 저장해 주세요.");
    } catch (error) {
      if (!mountedRef.current || activeReqIdRef.current !== reqId) return;
      setAiError(apiErrorMessage(error, "AI 번역에 실패했습니다."));
    } finally {
      if (activeReqIdRef.current === reqId) activeReqIdRef.current = null;
      if (mountedRef.current) setTranslating(false);
    }
  };

  const handleCancelAi = () => {
    const reqId = activeReqIdRef.current;
    if (!reqId) return;
    activeReqIdRef.current = null;
    setTranslating(false);
    void cancelAiTranslation(reqId).catch(() => {});
  };

  const save = async () => {
    if (!changed || translating) return;
    const trimmed = translations.map((text) => text.trim());
    const seed = isDefaultLyrics
      ? { source: "ytmusic" as const, synced, lines }
      : undefined;
    await run(() => api.saveTranslations(song.videoId, trimmed, seed).then(() => {}));
  };

  return (
    <>
      <div className={styles.aiBar}>
        {activeChoice ? (
          <>
            <ModelPicker
              groups={modelGroups}
              value={activeChoice}
              disabled={translating || saving}
              onSelect={handleSelectModel}
            />
            <div className={styles.aiActions}>
              {translating ? (
                <>
                  <span className={styles.translatingStatus} role="status" aria-live="polite">
                    <span className={styles.spinner} aria-hidden="true" />
                    {activeOptions.polish ? "번역 · 윤문 중…" : "번역 중…"}
                  </span>
                  <button
                    type="button"
                    className={`${button.pill} ${button.quiet} ${styles.aiButton}`}
                    onClick={handleCancelAi}
                  >
                    취소
                  </button>
                </>
              ) : (
                <button
                  type="button"
                  className={`${button.pill} ${styles.aiButton}`}
                  disabled={saving || lines.length === 0}
                  onClick={() => void handleAiTranslate()}
                >
                  <SparklesIcon />
                  {filled > 0 ? "다시 번역" : "AI 번역"}
                </button>
              )}
              <button
                type="button"
                className={`${button.icon} ${button.muted} ${styles.aiSettingsButton}`}
                aria-label="AI 번역 설정"
                data-tooltip=""
                disabled={translating}
                onClick={openAiSettingsDialog}
              >
                <SettingsIcon />
              </button>
            </div>
          </>
        ) : (
          <div className={styles.aiSetup}>
            <span className={styles.aiSetupText}>
              <SparklesIcon className={styles.aiSetupIcon} />
              <span>
                {configuredProviders.length > 0
                  ? "선택한 프로바이더에 모델을 입력해 주세요"
                  : "AI로 한국어 번역을 자동으로 채울 수 있습니다"}
              </span>
            </span>
            <button
              type="button"
              className={`${button.pill} ${styles.aiButton}`}
              onClick={openAiSettingsDialog}
            >
              {configuredProviders.length > 0 ? "모델 설정" : "API 키 설정"}
            </button>
          </div>
        )}
      </div>

      {activeChoice ? (
        <div className={styles.optionsBar} aria-label="번역 품질 옵션">
          <div className={styles.optionGroup} role="radiogroup" aria-label="번역 성향">
            {TRANSLATION_STYLE_OPTIONS.map((opt) => (
              <button
                key={opt.value}
                type="button"
                role="radio"
                aria-checked={activeOptions.style === opt.value}
                className={styles.optionChip}
                disabled={translating || saving}
                onClick={() => handleUpdateOptions({ style: opt.value })}
              >
                {opt.shortLabel}
              </button>
            ))}
          </div>
          <span className={styles.optionDivider} aria-hidden="true" />
          <div className={styles.optionGroup} role="radiogroup" aria-label="번역 말투">
            {SPEECH_LEVEL_OPTIONS.map((opt) => (
              <button
                key={opt.value}
                type="button"
                role="radio"
                aria-checked={activeOptions.speechLevel === opt.value}
                className={styles.optionChip}
                disabled={translating || saving}
                onClick={() => handleUpdateOptions({ speechLevel: opt.value })}
              >
                {opt.label}
              </button>
            ))}
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={activeOptions.polish}
            className={styles.polishChip}
            disabled={translating || saving}
            onClick={() => handleUpdateOptions({ polish: !activeOptions.polish })}
          >
            {activeOptions.polish ? <CheckIcon className={styles.polishChipIcon} /> : null}
            2단계 윤문
          </button>
        </div>
      ) : null}

      <DialogList>
        <ol className={styles.rows}>
          {lines.map((line, index) => (
            <TranslationRow
              key={index}
              index={index}
              id={`${idPrefix}-${index}`}
              timeLabel={synced ? formatTime(line.startMs) : String(index + 1)}
              original={line.text}
              stanza={line.stanza}
              value={translations[index] ?? ""}
              registerField={registerField}
              onChangeLine={onChangeLine}
              onPasteLine={onPaste}
              onKeyDownLine={onKeyDown}
            />
          ))}
        </ol>
      </DialogList>

      <DialogFooter
        error={saveError ?? aiError}
        status={
          <span className={styles.count}>
            {isDefaultLyrics
              ? `번역 ${filled}/${translations.length}줄 · 저장 시 기본 가사 함께 저장`
              : `번역 ${filled}/${translations.length}줄`}
          </span>
        }
        saving={saving}
        disabled={!changed || translating}
        onSave={save}
        unsaved={changed ? "저장하지 않은 번역이 있습니다." : undefined}
      />
    </>
  );
}

/**
 * MeloDesk 알약·유리 패널 언어에 맞춘 커스텀 AI 모델 선택 드롭다운.
 * 열려 있을 때 Esc와 바깥 클릭은 대화상자보다 먼저(capture) 가로채 드롭다운만 닫는다.
 */
const ModelPicker = memo(function ModelPicker({
  groups,
  value,
  disabled,
  onSelect,
}: {
  groups: readonly ModelGroup[];
  value: ModelChoice;
  disabled: boolean;
  onSelect: (next: ModelChoice) => void;
}) {
  const menuId = useId();
  const anchorRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);

  const isOpen = open && !disabled;

  const activeGroup = groups.find((g) => g.provider === value.provider);
  const activeOption = activeGroup?.models.find((m) => m.id === value.model);
  const providerLabel = activeGroup?.label ?? AI_PROVIDER_META[value.provider].label;
  const modelLabel = activeOption?.label ?? value.model;

  const closeMenu = useCallback((returnFocus = false) => {
    setOpen(false);
    if (returnFocus) triggerRef.current?.focus();
  }, []);

  // 열려 있는 동안 Esc·바깥 클릭은 대화상자보다 먼저 받아 드롭다운만 닫는다.
  useEffect(() => {
    if (!isOpen) return;
    const scope = anchorRef.current?.closest("dialog") ?? document;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing) return;
      event.preventDefault();
      event.stopPropagation();
      closeMenu(true);
    };
    const onPointerDown = (event: PointerEvent) => {
      if (event.target instanceof Node && !anchorRef.current?.contains(event.target)) {
        closeMenu(false);
      }
    };
    scope.addEventListener("keydown", onKeyDown as EventListener, true);
    scope.addEventListener("pointerdown", onPointerDown as EventListener, true);
    return () => {
      scope.removeEventListener("keydown", onKeyDown as EventListener, true);
      scope.removeEventListener("pointerdown", onPointerDown as EventListener, true);
    };
  }, [isOpen, closeMenu]);

  // 열릴 때 현재 선택된 항목으로 스크롤·초점을 맞춘다.
  useEffect(() => {
    if (!isOpen) return;
    const target =
      menuRef.current?.querySelector<HTMLButtonElement>('[role="option"][aria-selected="true"]') ??
      menuRef.current?.querySelector<HTMLButtonElement>('[role="option"]');
    target?.scrollIntoView({ block: "nearest" });
    target?.focus({ preventScroll: true });
  }, [isOpen]);

  const handleTriggerKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      setOpen(true);
    }
  };

  const handleMenuKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const options = Array.from(menuRef.current?.querySelectorAll<HTMLButtonElement>('[role="option"]') ?? []);
    if (options.length === 0) return;
    const currentIndex = options.findIndex((el) => el === document.activeElement);
    let nextIndex: number | null = null;
    if (event.key === "ArrowDown") nextIndex = currentIndex < 0 ? 0 : (currentIndex + 1) % options.length;
    else if (event.key === "ArrowUp") nextIndex = currentIndex <= 0 ? options.length - 1 : currentIndex - 1;
    else if (event.key === "Home") nextIndex = 0;
    else if (event.key === "End") nextIndex = options.length - 1;
    else if (event.key === "Tab") {
      closeMenu(false);
      return;
    }
    if (nextIndex === null) return;
    event.preventDefault();
    options[nextIndex]?.focus();
  };

  return (
    <div ref={anchorRef} className={styles.modelAnchor}>
      <button
        ref={triggerRef}
        type="button"
        className={styles.modelTrigger}
        aria-label="AI 번역 모델 선택"
        aria-haspopup="listbox"
        aria-expanded={isOpen}
        aria-controls={menuId}
        disabled={disabled}
        onClick={() => setOpen((prev) => !prev)}
        onKeyDown={handleTriggerKeyDown}
      >
        <span className={styles.modelTriggerLabel}>
          <span className={styles.modelTriggerProvider}>{providerLabel}</span>
          <span className={styles.modelTriggerSep} aria-hidden="true">
            ·
          </span>
          <span className={styles.modelTriggerName}>{modelLabel}</span>
        </span>
        <ChevronDownIcon className={styles.modelChevron} />
      </button>

      <div
        ref={menuRef}
        id={menuId}
        role="listbox"
        aria-label="AI 번역 모델 목록"
        className={styles.modelMenu}
        hidden={!isOpen}
        onKeyDown={handleMenuKeyDown}
      >
        <div className={`${styles.modelMenuList} ${scrollFade.fade}`}>
          {groups.map((group, groupIndex) => (
            <div key={group.provider} role="group" aria-label={group.label} className={styles.modelGroup}>
              {groupIndex > 0 ? <div role="separator" className={styles.modelDivider} /> : null}
              <p className={styles.modelGroupLabel} aria-hidden="true">
                {group.label}
              </p>
              {group.models.map((opt) => {
                const selected = value.provider === group.provider && value.model === opt.id;
                return (
                  <button
                    key={`${group.provider}:${opt.id}`}
                    type="button"
                    role="option"
                    aria-selected={selected}
                    tabIndex={selected ? 0 : -1}
                    className={styles.modelOption}
                    onClick={() => {
                      onSelect({ provider: group.provider, model: opt.id });
                      closeMenu(true);
                    }}
                  >
                    <span className={styles.modelOptionText}>
                      <span className={styles.modelOptionLabel}>{opt.label}</span>
                      {opt.label !== opt.id ? <span className={styles.modelOptionId}>{opt.id}</span> : null}
                    </span>
                    {selected ? <CheckIcon className={styles.modelOptionCheck} /> : null}
                  </button>
                );
              })}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
});

const TranslationRow = memo(function TranslationRow({
  index,
  id,
  timeLabel,
  original,
  stanza,
  value,
  registerField,
  onChangeLine,
  onPasteLine,
  onKeyDownLine,
}: {
  index: number;
  id: string;
  timeLabel: string;
  original: string;
  stanza?: boolean;
  value: string;
  registerField: (index: number, node: HTMLTextAreaElement | null) => void;
  onChangeLine: (index: number, value: string) => void;
  onPasteLine: (index: number, event: ClipboardEvent<HTMLTextAreaElement>) => void;
  onKeyDownLine: (index: number, event: ReactKeyboardEvent<HTMLTextAreaElement>) => void;
}) {
  return (
    <li className={styles.row} data-stanza={stanza || undefined}>
      {/* 시각 없는 가사는 시각 자리에 줄 번호를 보인다. */}
      <span className={styles.time}>{timeLabel}</span>
      <label className={styles.original} htmlFor={id}>
        {original}
      </label>
      <textarea
        id={id}
        ref={(node) => registerField(index, node)}
        className={styles.field}
        rows={1}
        value={value}
        placeholder="번역"
        spellCheck={false}
        onChange={(event) => onChangeLine(index, event.target.value)}
        onPaste={(event) => onPasteLine(index, event)}
        onKeyDown={(event) => onKeyDownLine(index, event)}
      />
    </li>
  );
});
