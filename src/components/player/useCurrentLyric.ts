import { useEffect, useRef, useState } from "react";
import { locate, nextLyricCueMs } from "@/lib/lyrics";
import type { LyricLine } from "@/lib/song";
import type { Clock } from "./usePlaybackClock";

/** 지금 부르는 가사 줄(번호와 글자). 첫 줄 전, 간주 중, 빈 줄이면 null이다. 줄 경계 시각에만 깨어난다. */
export function useCurrentLyric(lines: readonly LyricLine[], clock: Clock): { index: number; text: string } | null {
  const [index, setIndex] = useState(-1);
  const indexRef = useRef(-1);

  useEffect(() => {
    if (lines.length === 0) return;
    return clock.subscribeCue(
      (ms) => nextLyricCueMs(lines, ms),
      (ms) => {
        const position = locate(lines, ms);
        const next = position.interludeBefore === null ? position.index : -1;
        if (next !== indexRef.current) {
          indexRef.current = next;
          setIndex(next);
        }
      },
    );
  }, [clock, lines]);

  const text = lines[index]?.text;
  return text ? { index, text } : null;
}
