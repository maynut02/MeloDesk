import { memo, useEffect, useMemo, useRef, useState } from "react";
import { openAiSettingsDialog } from "@/components/AiSettingsDialog";
import { CloseIcon, SparklesIcon } from "@/components/icons";
import {
  cancelAiTranslation,
  refreshAiConfig,
  resolveActiveSelection,
  resolveAiOptions,
  translateLyricsToKorean,
  useAiConfig,
} from "@/lib/aiTranslate";
import { api, apiErrorMessage } from "@/lib/api";
import type { AiProvider } from "@/lib/bridge";
import { markLyricsSaved } from "@/lib/lyricsPresence";
import type { LyricLine, Song } from "@/lib/song";
import { showToast } from "@/lib/toast";
import { useNowPlaying } from "./nowPlayingContext";
import styles from "./QuickTranslateButton.module.css";

type Props = {
  song: Song;
  lines: readonly LyricLine[];
  synced: boolean;
  /** 번역 저장 후 reload 직전에 현재 보이는 가사 좌표를 캡처해 0px 앵커 고정 FLIP으로 펼친다. */
  onBeforeReload: () => void;
  className?: string;
};

/**
 * 가사 영역 오른쪽 하단에 뜨는 원클릭 AI 한국어 번역 원형 버튼.
 * - 번역이 없고 외국어 위주 가사일 때만 마운트된다(곡 변경·번역 완료·번역 창 열림 시 언마운트되며 진행 중 요청 자동 취소).
 * - 클릭 한 번으로 기본 설정된 AI 모델 번역 → DB 자동 저장(YouTube Music 기본 가사는 함께 저장)까지 완료한다.
 * - 번역 진행 중 다시 클릭하면 요청을 즉시 취소하고, API 키/모델이 미설정이면 AI 설정 창을 연다.
 */
export const QuickTranslateButton = memo(function QuickTranslateButton({
  song,
  lines,
  synced,
  onBeforeReload,
  className,
}: Props) {
  const aiConfig = useAiConfig();
  const { reload } = useNowPlaying();
  const [translating, setTranslating] = useState(false);
  const reqIdRef = useRef<string | null>(null);
  const attemptIdRef = useRef(0);
  const mountedRef = useRef(true);
  const resetTimerRef = useRef<number | undefined>(undefined);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      attemptIdRef.current += 1;
      window.clearTimeout(resetTimerRef.current);
      const reqId = reqIdRef.current;
      reqIdRef.current = null;
      if (reqId) {
        void cancelAiTranslation(reqId).catch(() => {});
      }
    };
  }, []);

  const activeChoice = useMemo(() => resolveActiveSelection(aiConfig), [aiConfig]);

  const label = translating
    ? "AI 번역 취소"
    : aiConfig !== null && (!activeChoice || !activeChoice.model)
      ? "AI 번역 설정"
      : "AI 번역";

  const handleClick = async () => {
    if (translating) {
      attemptIdRef.current += 1;
      const reqId = reqIdRef.current;
      reqIdRef.current = null;
      window.clearTimeout(resetTimerRef.current);
      setTranslating(false);
      if (reqId) {
        void cancelAiTranslation(reqId).catch(() => {});
        showToast("AI 번역을 취소했습니다");
      }
      return;
    }
    if (lines.length === 0) return;

    const attempt = ++attemptIdRef.current;
    setTranslating(true);

    let choice: { provider: AiProvider; model: string } | null = null;
    let resolvedCfg = aiConfig;
    try {
      resolvedCfg = aiConfig ?? (await refreshAiConfig().catch(() => null));
      if (!mountedRef.current || attemptIdRef.current !== attempt) return;
      choice = resolveActiveSelection(resolvedCfg);
    } catch {
      choice = null;
    }

    if (!choice || !choice.model) {
      if (mountedRef.current && attemptIdRef.current === attempt) setTranslating(false);
      if (choice && !choice.model) {
        showToast("사용할 AI 모델을 설정해 주세요");
      }
      openAiSettingsDialog();
      return;
    }

    const targetVideoId = song.videoId;
    const isDefaultLyrics = song.lines.length === 0 && Boolean(song.musicLyrics);
    const reqId = `qtr-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    reqIdRef.current = reqId;
    let succeeded = false;

    try {
      const result = await translateLyricsToKorean({
        provider: choice.provider,
        model: choice.model,
        title: song.title,
        artist: song.artist,
        lines: lines.map((line) => line.text),
        requestId: reqId,
        options: resolveAiOptions(resolvedCfg),
      });
      if (!mountedRef.current || attemptIdRef.current !== attempt) return;

      const trimmed = lines.map((_, idx) => (result.translations[idx] ?? "").replace(/\r?\n/g, " ").trim());
      if (!trimmed.some((text) => text.length > 0)) {
        throw new Error("번역 결과를 생성하지 못했습니다.");
      }

      const seed = isDefaultLyrics ? { source: "ytmusic" as const, synced, lines: [...lines] } : undefined;
      await api.saveTranslations(targetVideoId, trimmed, { synced: song.lyricsSynced, lines: song.lines }, seed);
      if (!mountedRef.current || attemptIdRef.current !== attempt) return;

      succeeded = true;
      markLyricsSaved(targetVideoId, true);
      onBeforeReload();
      reload(targetVideoId);
      showToast("AI 번역이 저장되었습니다");

      // reload 직후 hasTranslation이 true가 되어 버튼이 언마운트되기 전 1프레임 깜빡임을 막는다.
      resetTimerRef.current = window.setTimeout(() => {
        if (mountedRef.current) setTranslating(false);
      }, 2000);
    } catch (error) {
      if (!mountedRef.current || attemptIdRef.current !== attempt) return;
      showToast(apiErrorMessage(error, "AI 번역에 실패했습니다."));
    } finally {
      if (attemptIdRef.current === attempt) {
        reqIdRef.current = null;
        if (!succeeded && mountedRef.current) {
          setTranslating(false);
        }
      }
    }
  };

  return (
    <button
      type="button"
      className={`${styles.button}${className ? ` ${className}` : ""}`}
      aria-label={label}
      aria-busy={translating || undefined}
      data-busy={translating || undefined}
      data-tooltip=""
      data-no-sheet-drag=""
      onClick={() => void handleClick()}
    >
      <span className={styles.iconStack} aria-hidden="true">
        <span className={`${styles.layer} ${styles.idleLayer}`}>
          <SparklesIcon />
        </span>
        <span className={`${styles.layer} ${styles.spinnerLayer}`}>
          <span className={styles.spinner} />
        </span>
        <span className={`${styles.layer} ${styles.cancelLayer}`}>
          <CloseIcon />
        </span>
      </span>
    </button>
  );
});
