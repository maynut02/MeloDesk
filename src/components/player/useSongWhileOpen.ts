import { useEffect, useRef, useState } from "react";
import { markLyricsSaved } from "@/lib/lyricsPresence";
import type { Song } from "@/lib/song";
import { useNowPlaying } from "./nowPlayingContext";

/** 대화상자 닫힘 전환(--dur-lg = 250ms)이 끝난 뒤 DOM·옵저버를 정리하기까지의 여유(ms) */
const DIALOG_CLOSE_UNMOUNT_MS = 350;

/**
 * 대화상자가 한 번도 열리지 않았거나 닫힘 애니메이션이 끝난 뒤에는 `<Dialog>` 자체를 마운트하지 않는다.
 * 열릴 때는 즉시 마운트해 `<dialog>`의 `@starting-style` 진입 전환을 그대로 쓰고,
 * 닫힐 때는 퇴장 전환(--dur-lg)이 끝난 뒤 DOM과 내부 ResizeObserver를 정리한다.
 */
export function useDialogMounted(open: boolean): boolean {
  const [mounted, setMounted] = useState(open);
  if (open && !mounted) setMounted(true);
  useEffect(() => {
    if (open || !mounted) return;
    const timer = window.setTimeout(() => setMounted(false), DIALOG_CLOSE_UNMOUNT_MS);
    return () => window.clearTimeout(timer);
  }, [open, mounted]);
  return mounted;
}

/**
 * 창이 다루는 곡. 여는 순간의 곡을 붙들고, 열려 있는 동안 다음 곡으로 넘어가도(현재 재생목록) 바꾸지 않는다.
 * 가사·번역을 고치는 사이 곡이 넘어가면 고치던 것이 다음 곡에 저장되거나, 줄 수가 다른 곡에 맞추다 화면이 깨지기 때문이다.
 * 같은 곡의 새 데이터(가사를 다시 받음)는 따라간다. 닫힌 뒤에도 다시 열 때까지 그 곡을 둔다(창의 내용은 닫힌 뒤에도 남아 있다).
 */
export function useSongWhileOpen(song: Song, open: boolean): Song {
  const [held, setHeld] = useState(song);
  const [wasOpen, setWasOpen] = useState(open);
  if (open !== wasOpen) setWasOpen(open);
  const next = (open && !wasOpen) || held.videoId === song.videoId ? song : held;
  if (next !== held) setHeld(next);
  return next;
}

/**
 * 가사·싱크·번역 저장/삭제 공통 흐름.
 * 저장 중 창을 닫았다 다시 열어도 늦게 끝난 옛 요청이 새 창을 닫지 않도록 마운트 상태를 추적하고,
 * 성공 시 가사 유무 캐시 갱신 → 곡 데이터 재조회 → 완료 콜백 순으로 처리한다.
 */
export function useLyricsMutation(
  videoId: string,
  {
    hasLyrics = true,
    fallbackError = "저장에 실패했습니다.",
    onDone,
  }: {
    hasLyrics?: boolean;
    fallbackError?: string;
    onDone: () => void;
  },
) {
  const { reload } = useNowPlaying();
  const mountedRef = useRef(false);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = async (action: () => Promise<void | (() => void)>) => {
    if (saving) return;
    setSaving(true);
    setError(null);
    try {
      const afterReload = await action();
      markLyricsSaved(videoId, hasLyrics);
      reload(videoId);
      afterReload?.();
      if (mountedRef.current) onDone();
    } catch (caught) {
      if (mountedRef.current) setError(caught instanceof Error ? caught.message : fallbackError);
    } finally {
      if (mountedRef.current) setSaving(false);
    }
  };

  return { saving, error, run };
}
