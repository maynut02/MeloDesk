import { useCallback, useLayoutEffect, useMemo, useRef } from "react";
import { useNowPlaying, useQueue } from "./nowPlayingContext";
import type { Player } from "./usePlayer";

/** 이전 곡을 눌렀을 때 이만큼 넘게 들었으면 이전 곡으로 가지 않고 지금 곡을 처음부터 다시 튼다. */
const RESTART_AFTER_MS = 3000;

/**
 * 이전·다음 곡으로 넘기는 동작(재생 화면과 미니 플레이어가 함께 쓴다).
 * 이전 버튼: 곡을 조금 들었거나 현재 재생목록의 첫 곡이면 지금 곡을 처음부터, 아니면 앞 곡으로 간다.
 * 다음: 뒤에 곡도 자동 재생 곡도 없으면(전체 반복이 아닐 때) hasNext가 false다.
 */
export function useTrackSkip(player: Player) {
  const { tracks, index, repeat, upcoming, queueLoad } = useQueue();
  const { skip } = useNowPlaying();
  const { seek, readMs } = player;
  const indexRef = useRef(index);
  useLayoutEffect(() => {
    indexRef.current = index;
  }, [index]);

  const previous = useCallback(() => {
    if (indexRef.current <= 0 || readMs() > RESTART_AFTER_MS) seek(0);
    else skip(-1);
  }, [readMs, seek, skip]);
  const next = useCallback(() => skip(1), [skip]);

  const count = tracks.length;
  const hasPrevious = index > 0;
  const hasNext = index < count - 1 || upcoming.length > 0 || (!queueLoad && repeat === "all" && count > 1);

  return useMemo(
    () => ({
      /** 현재 재생목록의 곡 수 */
      count,
      /** 앞에 곡이 있다(첫 곡이 아니다). */
      hasPrevious,
      hasNext,
      previous,
      next,
      /** 되감지 않고 바로 앞(-1)·뒤(1) 곡으로 간다(미니 플레이어를 쓸어 넘길 때). 갈 곡이 없으면 아무 일도 없다. */
      skip,
    }),
    [count, hasPrevious, hasNext, previous, next, skip],
  );
}
