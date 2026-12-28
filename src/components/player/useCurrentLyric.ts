import { useLayoutEffect, useState } from "react";
import { locate, nextLyricCueMs } from "@/lib/lyrics";
import type { LyricLine } from "@/lib/song";
import type { Clock } from "./usePlaybackClock";

/** 첫 줄 전·간주·빈 줄은 null. 같은 가사가 이어질 때는 줄 번호가 달라도 표시가 바뀌지 않는다. */
export function useCurrentLyric(lines: readonly LyricLine[] | null, clock: Clock): string | null {
  const [text, setText] = useState<string | null>(null);

  // 구독 즉시 현재 시각을 받는다. 곡 교체나 오류 복구 때 이전 가사가 한 프레임 보이지 않게 한다.
  useLayoutEffect(() => {
    if (!lines?.length) return;
    return clock.subscribeCue(
      (ms) => nextLyricCueMs(lines, ms),
      (ms) => {
        const { index, interludeBefore } = locate(lines, ms);
        setText(interludeBefore === null ? lines[index]?.text || null : null);
      },
    );
  }, [clock, lines]);

  return lines?.length ? text : null;
}
