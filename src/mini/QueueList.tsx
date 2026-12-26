import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { PlayingBars } from "@/components/player/PlayingBars";
import scrollFade from "@/components/ScrollFade.module.css";
import { formatTime } from "@/lib/lyrics";
import type { Track } from "@/lib/song";
import { smallThumbnailUrl } from "@/lib/youtube";
import { prefersReducedMotion } from "./miniQueue";
import styles from "./MiniQueue.module.css";

const QUEUE_ROW_BASE_REM = 3.5;
const QUEUE_DIVIDER_REM = 2;
const QUEUE_VIEWPORT_REM = 18;
const QUEUE_OVERSCAN_ROWS = 6;

export type QueueMetrics = {
  rowBase: number;
  rowStride: number;
  dividerHeight: number;
  viewportHeight: number;
};

export type QueueWindow = {
  tStart: number;
  tEnd: number;
  showDivider: boolean;
  uStart: number;
  uEnd: number;
  paddingTop: number;
  paddingBottom: number;
};

function readInitialQueueMetrics(): QueueMetrics {
  const rem =
    typeof window !== "undefined" ? parseFloat(getComputedStyle(document.documentElement).fontSize) || 16 : 16;
  const dpr = typeof window !== "undefined" && window.devicePixelRatio > 0 ? window.devicePixelRatio : 1;
  // Chromium floors 1px CSS borders to whole physical pixels (e.g. 0.8 CSS px at 125% DPI).
  const rowGap = Math.max(1, Math.floor(dpr)) / dpr;
  const rowBase = QUEUE_ROW_BASE_REM * rem;
  return {
    rowBase,
    rowStride: rowBase + rowGap,
    dividerHeight: QUEUE_DIVIDER_REM * rem,
    viewportHeight: QUEUE_VIEWPORT_REM * rem,
  };
}

function trackOffsetPx(index: number, metrics: QueueMetrics): number {
  return index <= 0 ? 0 : metrics.rowBase + (index - 1) * metrics.rowStride;
}

function sectionHeightPx(count: number, metrics: QueueMetrics): number {
  return count <= 0 ? 0 : metrics.rowBase + (count - 1) * metrics.rowStride;
}

export function computeQueueWindow(
  trackCount: number,
  upcomingCount: number,
  scrollTop: number,
  metrics: QueueMetrics,
): QueueWindow {
  const safeTracks = Number.isFinite(trackCount) && trackCount > 0 ? Math.floor(trackCount) : 0;
  const safeUpcoming = Number.isFinite(upcomingCount) && upcomingCount > 0 ? Math.floor(upcomingCount) : 0;
  const rowStride = Number.isFinite(metrics.rowStride) && metrics.rowStride > 0 ? metrics.rowStride : 1;
  const rowBase = Number.isFinite(metrics.rowBase) && metrics.rowBase > 0 ? Math.min(metrics.rowBase, rowStride) : rowStride;
  const dividerHeight = Number.isFinite(metrics.dividerHeight) && metrics.dividerHeight >= 0 ? metrics.dividerHeight : 0;
  const viewportHeight =
    Number.isFinite(metrics.viewportHeight) && metrics.viewportHeight > 0 ? metrics.viewportHeight : rowStride;
  const safeMetrics: QueueMetrics = { rowBase, rowStride, dividerHeight, viewportHeight };

  const hasUpcoming = safeUpcoming > 0;
  const tracksHeight = sectionHeightPx(safeTracks, safeMetrics);
  const dividerTop = tracksHeight;
  const upcomingTop = tracksHeight + (hasUpcoming ? safeMetrics.dividerHeight : 0);
  const upcomingHeight = sectionHeightPx(safeUpcoming, safeMetrics);
  const totalHeight = upcomingTop + upcomingHeight;

  if (totalHeight <= 0) {
    return { tStart: 0, tEnd: 0, showDivider: false, uStart: 0, uEnd: 0, paddingTop: 0, paddingBottom: 0 };
  }

  const safeScrollTop = Number.isFinite(scrollTop) ? scrollTop : 0;
  const maxScroll = Math.max(0, totalHeight - safeMetrics.viewportHeight);
  const viewTop = Math.max(0, Math.min(safeScrollTop, maxScroll));
  const overscanPx = QUEUE_OVERSCAN_ROWS * safeMetrics.rowStride;
  const winTop = Math.max(0, viewTop - overscanPx);
  const winBottom = Math.min(totalHeight, viewTop + safeMetrics.viewportHeight + overscanPx);

  let tStart = 0;
  let tEnd = 0;
  if (safeTracks > 0 && winTop < tracksHeight && winBottom > 0) {
    tStart =
      winTop < safeMetrics.rowBase
        ? 0
        : Math.min(safeTracks - 1, 1 + Math.floor((winTop - safeMetrics.rowBase) / safeMetrics.rowStride));
    tEnd =
      winBottom <= safeMetrics.rowBase
        ? 1
        : Math.min(safeTracks, 1 + Math.ceil((winBottom - safeMetrics.rowBase) / safeMetrics.rowStride));
  }

  const showDivider = hasUpcoming && winTop < upcomingTop && winBottom > dividerTop;

  let uStart = 0;
  let uEnd = 0;
  if (hasUpcoming) {
    const uWinTop = winTop - upcomingTop;
    const uWinBottom = winBottom - upcomingTop;
    if (uWinTop < upcomingHeight && uWinBottom > 0) {
      uStart =
        uWinTop < safeMetrics.rowBase
          ? 0
          : Math.min(safeUpcoming - 1, 1 + Math.floor((uWinTop - safeMetrics.rowBase) / safeMetrics.rowStride));
      uEnd =
        uWinBottom <= safeMetrics.rowBase
          ? 1
          : Math.min(safeUpcoming, 1 + Math.ceil((uWinBottom - safeMetrics.rowBase) / safeMetrics.rowStride));
    }
  }

  const paddingTop =
    tEnd > tStart
      ? trackOffsetPx(tStart, safeMetrics)
      : showDivider
        ? dividerTop
        : uEnd > uStart
          ? upcomingTop + trackOffsetPx(uStart, safeMetrics)
          : 0;

  const renderedBottom =
    uEnd > uStart
      ? upcomingTop + sectionHeightPx(uEnd, safeMetrics)
      : showDivider
        ? upcomingTop
        : tEnd > tStart
          ? sectionHeightPx(tEnd, safeMetrics)
          : 0;

  const paddingBottom = Math.max(0, totalHeight - renderedBottom);

  return { tStart, tEnd, showDivider, uStart, uEnd, paddingTop, paddingBottom };
}

function sameQueueSlice(a: QueueWindow, b: QueueWindow): boolean {
  return (
    a.tStart === b.tStart &&
    a.tEnd === b.tEnd &&
    a.showDivider === b.showDivider &&
    a.uStart === b.uStart &&
    a.uEnd === b.uEnd
  );
}

const QueueRow = memo(function QueueRow({
  track,
  isCurrent,
  passed,
  playing,
  separated,
  onSelect,
  index,
}: {
  track: Track;
  isCurrent: boolean;
  passed: boolean;
  playing: boolean;
  separated: boolean;
  index?: number;
  onSelect: (videoId: string, index?: number) => void;
}) {
  const handleClick = useCallback(() => onSelect(track.videoId, index), [onSelect, track.videoId, index]);
  return (
    <li
      className={styles.queueItem}
      data-current={isCurrent ? "true" : undefined}
      data-passed={passed || undefined}
      data-sep={separated ? "" : undefined}
    >
      <button
        type="button"
        className={styles.queueRow}
        aria-current={isCurrent ? "true" : undefined}
        onClick={handleClick}
      >
        <span className={styles.queueThumbWrap}>
          <img
            className={styles.queueThumb}
            src={smallThumbnailUrl(track.videoId)}
            width={40}
            height={40}
            loading="lazy"
            decoding="async"
            alt=""
            draggable={false}
          />
          {isCurrent ? <PlayingBars playing={playing} /> : null}
        </span>
        <span className={styles.queueRowText}>
          <span className={styles.queueRowTitle}>{track.title}</span>
          <span className={styles.queueRowArtist}>{track.artist}</span>
        </span>
        {track.durationSec ? (
          <span className={styles.queueDuration}>{formatTime(track.durationSec * 1000)}</span>
        ) : null}
      </button>
    </li>
  );
});

export type QueueListProps = {
  tracks: readonly Track[];
  currentIndex: number;
  upcoming: readonly Track[];
  playing: boolean;
  open: boolean;
  onSelect: (videoId: string, index?: number) => void;
};

/**
 * 미니 플레이어 재생목록 가상화 리스트.
 * - DPI/scaleY 역보정 캘리브레이션, 현재 곡 PlayingBars, 자동 재생 예정 구분선, O(1) 현재 곡 스크롤, 패시브 rAF 스크롤, ScrollFade를 제공한다.
 * - `open`이 `false -> true`로 전환될 때마다 현재 곡 직전 줄이 상단에 걸치도록 즉시 재정렬한다.
 */
export const QueueList = memo(function QueueList({
  tracks,
  currentIndex,
  upcoming,
  playing,
  open,
  onSelect,
}: QueueListProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const placedRef = useRef(false);
  const prevOpenRef = useRef(false);
  const [metrics, setMetrics] = useState<QueueMetrics>(readInitialQueueMetrics);
  const [scrollTop, setScrollTop] = useState<number>(() =>
    currentIndex > 0 ? trackOffsetPx(currentIndex - 1, metrics) : 0,
  );
  const [wasOpen, setWasOpen] = useState(open);
  if (open !== wasOpen) {
    setWasOpen(open);
    if (open) {
      const targetTop = currentIndex > 0 ? trackOffsetPx(currentIndex - 1, metrics) : 0;
      if (scrollTop !== targetTop) setScrollTop(targetTop);
    }
  }

  const currentId = tracks[currentIndex]?.videoId ?? null;
  const win = computeQueueWindow(tracks.length, upcoming.length, scrollTop, metrics);

  const latestRef = useRef({
    trackCount: tracks.length,
    upcomingCount: upcoming.length,
    metrics,
    win,
  });
  useLayoutEffect(() => {
    latestRef.current = {
      trackCount: tracks.length,
      upcomingCount: upcoming.length,
      metrics,
      win,
    };
  });

  // 열릴 때(`open: false -> true`) 바로 앞 곡이 위 끝에 살짝 걸치도록 현재 곡 위치로 즉시 맞추고,
  // 열려 있는 동안 곡이 바뀌면 부드럽게 따라간다. 고정 줄 높이 산술 계산으로 O(1) 이동한다.
  useLayoutEffect(() => {
    const prevOpen = prevOpenRef.current;
    prevOpenRef.current = open;
    if (!open) return;
    const scroller = scrollRef.current;
    if (!scroller || currentId === null) return;
    const justOpened = !prevOpen;
    const follow = placedRef.current && !justOpened;
    placedRef.current = true;
    const targetTop = currentIndex > 0 ? trackOffsetPx(currentIndex - 1, latestRef.current.metrics) : 0;
    const smooth = follow && !prefersReducedMotion();
    scroller.scrollTo({ top: targetTop, behavior: smooth ? "smooth" : "instant" });
  }, [open, currentId, currentIndex]);

  const hasTracks = tracks.length > 0;

  // 실제 렌더된 줄 높이(배율·글꼴 크기 반영)와 뷰포트 높이를 rAF 병합 ResizeObserver로 보정해 긴 목록에서도 드리프트가 없다.
  // `.queuePanel`이 열리기 전 `transform: scale(0.975)` 상태여도 왜곡되지 않도록 scroller의 실측 scaleY로 역보정한다.
  useEffect(() => {
    const scroller = scrollRef.current;
    if (!scroller) return;
    let rafId = 0;

    const calibrate = () => {
      if (scroller.clientHeight <= 0 || scroller.offsetHeight <= 0) return;
      const style = getComputedStyle(scroller);
      const padY = (parseFloat(style.paddingTop) || 0) + (parseFloat(style.paddingBottom) || 0);
      const viewportHeight = Math.max(1, scroller.clientHeight - padY);
      const rawScaleY = scroller.getBoundingClientRect().height / scroller.offsetHeight;
      const scaleY = rawScaleY > 0.01 ? rawScaleY : 1;
      const dpr = window.devicePixelRatio > 0 ? window.devicePixelRatio : 1;
      const rowGap = Math.max(1, Math.floor(dpr)) / dpr;
      const baseEl = scroller.querySelector<HTMLLIElement>("li:not([data-sep])");
      const sepEl = scroller.querySelector<HTMLLIElement>("li[data-sep]");
      const divEl = scroller.querySelector<HTMLDivElement>("[data-queue-divider]");
      setMetrics((prev) => {
        const nextBase = baseEl ? baseEl.getBoundingClientRect().height / scaleY : prev.rowBase;
        const measuredStride = sepEl
          ? sepEl.getBoundingClientRect().height / scaleY
          : baseEl
            ? nextBase + rowGap
            : prev.rowStride;
        const nextStride = Math.max(nextBase, measuredStride);
        const nextDiv = divEl ? divEl.getBoundingClientRect().height / scaleY : prev.dividerHeight;
        if (
          Math.abs(nextBase - prev.rowBase) < 0.05 &&
          Math.abs(nextStride - prev.rowStride) < 0.05 &&
          Math.abs(nextDiv - prev.dividerHeight) < 0.05 &&
          Math.abs(viewportHeight - prev.viewportHeight) < 0.5
        ) {
          return prev;
        }
        return {
          rowBase: nextBase > 0 ? nextBase : prev.rowBase,
          rowStride: nextStride > 0 ? nextStride : prev.rowStride,
          dividerHeight: nextDiv > 0 ? nextDiv : prev.dividerHeight,
          viewportHeight,
        };
      });
    };

    const scheduleCalibrate = () => {
      if (rafId !== 0) return;
      rafId = window.requestAnimationFrame(() => {
        rafId = 0;
        calibrate();
      });
    };

    const observer = new ResizeObserver(scheduleCalibrate);
    observer.observe(scroller);
    return () => {
      observer.disconnect();
      if (rafId !== 0) window.cancelAnimationFrame(rafId);
    };
  }, [hasTracks]);

  // 패시브 스크롤 + rAF 병합으로 보이는 슬라이스 경계를 넘을 때만 React 상태를 갱신한다(줄 내부 스크롤 중 0회 리렌더).
  useEffect(() => {
    const scroller = scrollRef.current;
    if (!scroller) return;
    let rafId = 0;

    const flush = () => {
      rafId = 0;
      const top = scroller.scrollTop;
      const { trackCount, upcomingCount, metrics: curMetrics, win: curWin } = latestRef.current;
      const nextWin = computeQueueWindow(trackCount, upcomingCount, top, curMetrics);
      if (!sameQueueSlice(curWin, nextWin)) {
        setScrollTop(top);
      }
    };

    const onScroll = () => {
      if (rafId === 0) {
        rafId = window.requestAnimationFrame(flush);
      }
    };

    scroller.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      scroller.removeEventListener("scroll", onScroll);
      if (rafId !== 0) window.cancelAnimationFrame(rafId);
    };
  }, [hasTracks]);

  if (tracks.length === 0) {
    return <div className={styles.queueEmpty}>재생목록이 비어 있습니다</div>;
  }

  return (
    <div ref={scrollRef} className={`${styles.queueScroll} ${scrollFade.fade}`}>
      <div style={{ paddingTop: win.paddingTop, paddingBottom: win.paddingBottom }}>
        {win.tEnd > win.tStart ? (
          <ol className={styles.queueList}>
            {tracks.slice(win.tStart, win.tEnd).map((item, offset) => {
              const idx = win.tStart + offset;
              const isCurrent = idx === currentIndex;
              const passed = currentIndex >= 0 && idx < currentIndex;
              return (
                <QueueRow
                  key={`${item.videoId}-${idx}`}
                  index={idx}
                  track={item}
                  isCurrent={isCurrent}
                  passed={passed}
                  playing={isCurrent && playing}
                  separated={idx > 0}
                  onSelect={onSelect}
                />
              );
            })}
          </ol>
        ) : null}
        {win.showDivider ? (
          <div className={styles.queueSectionDivider} data-queue-divider="">
            자동 재생 예정
          </div>
        ) : null}
        {win.uEnd > win.uStart ? (
          <ol className={styles.queueList}>
            {upcoming.slice(win.uStart, win.uEnd).map((item, offset) => {
              const idx = win.uStart + offset;
              return (
                <QueueRow
                  key={`upcoming-${item.videoId}-${idx}`}
                  track={item}
                  isCurrent={false}
                  passed={false}
                  playing={false}
                  separated={idx > 0}
                  onSelect={onSelect}
                />
              );
            })}
          </ol>
        ) : null}
      </div>
    </div>
  );
});
