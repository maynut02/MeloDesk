import { useLayoutEffect, useRef, type RefObject } from "react";
import { PAGE_SCROLL_SELECTOR } from "@/components/PageScroll";
import type { Track } from "@/lib/song";

type Row = Pick<Track, "videoId" | "setVideoId">;
type View = { tracks: readonly Row[]; start: number; stride: number; top: number };

/** 이전 첫 줄의 보이던 부분을 유지한다. 머리글을 보는 중에는 곡을 따라가지 않는다. */
export function trackAnchorTop(before: View, next: Omit<View, "top">): number | null {
  const offset = before.top - before.start;
  const index = Math.floor(offset / before.stride);
  const track = before.tracks[index];
  if (!track || !next.tracks.length) return null;

  // TrackList와 같이 플레이리스트 항목 ID를 우선하고, 없으면 같은 영상의 등장 순서를 쓴다.
  let at = index;
  if (next.tracks[index] !== track) {
    if (track.setVideoId !== undefined) {
      at = next.tracks.findIndex((row) => row.setVideoId === track.setVideoId);
    } else {
      let occurrence = 0;
      for (let i = 0; i < index; i++) {
        if (before.tracks[i].videoId === track.videoId) occurrence++;
      }
      at = next.tracks.findIndex((row) => row.videoId === track.videoId && occurrence-- === 0);
    }
  }
  if (at < 0) {
    // 기준 곡을 지웠으면 가장 가까운 남은 줄을 그 자리에 둔다. 모두 바뀌었으면 원래 스크롤을 둔다.
    const positions = new Map<string, number>();
    next.tracks.forEach((row, i) => positions.set(row.setVideoId ?? row.videoId, i));
    for (let distance = 1; distance < before.tracks.length; distance++) {
      const after = before.tracks[index + distance];
      const prior = before.tracks[index - distance];
      const found = (after && positions.get(after.setVideoId ?? after.videoId))
        ?? (prior && positions.get(prior.setVideoId ?? prior.videoId));
      if (found !== undefined) {
        at = found;
        break;
      }
    }
    if (at < 0) return null;
  }
  return next.start + at * next.stride + (offset - index * before.stride);
}

/** 가상 목록의 보이지 않는 줄도 같은 높이다. 스크롤 중에는 scrollTop만 읽고, 교체·크기 변경 때만 실측한다. */
export function useTrackAnchor(containerRef: RefObject<HTMLElement | null>, tracks: readonly Track[] | undefined) {
  const saved = useRef<View | null>(null);
  useLayoutEffect(() => {
    const root = containerRef.current;
    const scroller = root?.closest<HTMLElement>(PAGE_SCROLL_SELECTOR);
    const list = root?.querySelector("li[data-index]")?.closest("ol");
    if (!root || !scroller || !list || !tracks?.length) {
      saved.current = null;
      return;
    }
    const measure = () => {
      const rowHeight = list.querySelector("li[data-index]")?.getBoundingClientRect().height;
      if (!rowHeight || !scroller.offsetHeight) return;
      const bounds = scroller.getBoundingClientRect();
      const scale = bounds.height / scroller.offsetHeight;
      if (scale <= 0.01) return;
      const stride = rowHeight / scale;
      const start = (list.getBoundingClientRect().top - bounds.top) / scale + scroller.scrollTop;
      const before = saved.current;
      if (before && before.tracks !== tracks) {
        const top = trackAnchorTop(before, { tracks, start, stride });
        // scroll 이벤트가 다음 프레임까지 밀려도 그대로인 곡을 예전 위치로 되돌리지 않는다.
        if (top !== null && Math.abs(top - before.top) > 0.5 && Math.abs(scroller.scrollTop - top) > 0.5) {
          scroller.scrollTop = top;
        }
      }
      saved.current = { tracks, start, stride, top: scroller.scrollTop };
    };
    // Activity 복귀 때는 부모 PageScroll이 이 효과 다음에 scrollTop을 복원한다.
    if (saved.current?.tracks !== tracks) measure();
    const onScroll = () => {
      if (saved.current) saved.current.top = scroller.scrollTop;
    };
    scroller.addEventListener("scroll", onScroll, { passive: true });
    const observer = new ResizeObserver(measure);
    observer.observe(root);
    observer.observe(list);
    return () => {
      observer.disconnect();
      scroller.removeEventListener("scroll", onScroll);
    };
  }, [containerRef, tracks]);
}
