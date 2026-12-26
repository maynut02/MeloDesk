import { memo, useLayoutEffect, useMemo, useRef, useState } from "react";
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

type Phase = "idle" | "translating" | "saving" | "saved";
type Attempt = { requestId: string | null; saving: boolean };

/**
 * 가사 영역 오른쪽 하단에 뜨는 원클릭 AI 한국어 번역 원형 버튼.
 * - 번역이 없고 외국어 위주 가사일 때만 마운트된다(곡 변경·번역 완료·번역 창 열림 시 언마운트되며 진행 중 요청 자동 취소).
 * - 클릭 한 번으로 기본 설정된 AI 모델 번역 → DB 자동 저장(YouTube Music 기본 가사는 함께 저장)까지 완료한다.
 * - 번역 중에는 다시 눌러 취소할 수 있다. DB 저장을 시작한 뒤에는 취소하지 않는다.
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
  const [phase, setPhase] = useState<Phase>("idle");
  const active = useRef<Attempt | null>(null);
  const resetTimer = useRef<number | undefined>(undefined);

  useLayoutEffect(() => {
    return () => {
      window.clearTimeout(resetTimer.current);
      const requestId = active.current?.requestId;
      active.current = null;
      if (requestId) void cancelAiTranslation(requestId).catch(() => {});
    };
  }, []);

  const activeChoice = useMemo(() => resolveActiveSelection(aiConfig), [aiConfig]);
  const label = phase === "saving" ? "AI 번역 저장 중"
    : phase === "saved" ? "AI 번역 저장됨"
    : phase === "translating" ? "AI 번역 취소"
    : aiConfig !== null && !activeChoice?.model ? "AI 번역 설정"
    : "AI 번역";

  const handleClick = async () => {
    const current = active.current;
    if (current) {
      // 상태 변경이 화면에 반영되기 전 들어온 클릭도 저장을 취소할 수 없다.
      if (current.saving) return;
      active.current = null;
      setPhase("idle");
      if (current.requestId) {
        void cancelAiTranslation(current.requestId).catch(() => {});
        showToast("AI 번역을 취소했습니다");
      }
      return;
    }
    if (lines.length === 0) return;

    const attempt: Attempt = { requestId: null, saving: false };
    active.current = attempt;
    setPhase("translating");
    const config = aiConfig ?? (await refreshAiConfig().catch(() => null));
    if (active.current !== attempt) return;
    const choice = activeChoice ?? resolveActiveSelection(config);
    if (!choice?.model) {
      active.current = null;
      setPhase("idle");
      if (choice) showToast("사용할 AI 모델을 설정해 주세요");
      openAiSettingsDialog();
      return;
    }

    const { videoId, lyricsVersion } = song;
    try {
      attempt.requestId = `qtr-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      const result = await translateLyricsToKorean({
        provider: choice.provider,
        model: choice.model,
        title: song.title,
        artist: song.artist,
        lines: lines.map((line) => line.text),
        requestId: attempt.requestId,
        options: resolveAiOptions(config),
      });
      if (active.current !== attempt) return;

      const trimmed = lines.map((_, idx) => (result.translations[idx] ?? "").replace(/\r?\n/g, " ").trim());
      if (!trimmed.some((text) => text.length > 0)) {
        throw new Error("번역 결과를 생성하지 못했습니다.");
      }

      attempt.requestId = null;
      attempt.saving = true;
      setPhase("saving");
      const seed = song.lines.length === 0 && song.musicLyrics
        ? { source: "ytmusic" as const, synced, lines }
        : undefined;
      await api.saveTranslations(videoId, trimmed, lyricsVersion, seed);
    } catch (error) {
      if (active.current !== attempt) return;
      active.current = null;
      setPhase("idle");
      const fallback = attempt.saving ? "AI 번역을 저장하지 못했습니다." : "AI 번역에 실패했습니다.";
      showToast(apiErrorMessage(error, fallback), { tone: "error" });
      return;
    }

    // 저장 도중 곡이 넘어가거나 버튼이 사라져도 저장한 곡의 캐시와 화면을 갱신한다.
    markLyricsSaved(videoId, true);
    if (active.current === attempt) onBeforeReload();
    reload(videoId);
    if (active.current !== attempt) return;
    showToast("AI 번역이 저장되었습니다");
    setPhase("saved");
    // 조회 직후 버튼이 사라지기 전 잠깐 다시 활성화되는 것을 막는다.
    resetTimer.current = window.setTimeout(() => {
      active.current = null;
      setPhase("idle");
    }, 2000);
  };

  return (
    <button
      type="button"
      className={`${styles.button}${className ? ` ${className}` : ""}`}
      aria-label={label}
      aria-busy={phase === "translating" || phase === "saving" || undefined}
      data-busy={phase !== "idle" || undefined}
      disabled={phase === "saving" || phase === "saved"}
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
