import {
  Fragment,
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type FocusEvent,
  type PointerEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { interludeGap, locate, nextLyricCueMs } from "@/lib/lyrics";
import type { LyricLine } from "@/lib/song";
import type { Clock } from "./usePlaybackClock";
import styles from "./LyricsView.module.css";

/** 현재 줄을 뷰포트 위에서 이 비율 지점에 맞춘다. */
const ANCHOR_RATIO = 0.36;
/** 사용자가 스크롤을 멈추고 이만큼 지나면 다시 현재 줄을 따라간다. */
const BROWSE_IDLE_MS = 3000;
/** 현재 줄에서 이 줄 수 이상 떨어지면 투명도·크기 위계가 더 낮아지지 않는다. */
const MAX_DISTANCE_STEPS = 4;
/** 터치가 이만큼 움직여야 탭이 아니라 드래그로 본다. */
const DRAG_SLOP_PX = 6;
/** WheelEvent.deltaMode가 줄 단위일 때 한 줄의 픽셀 수. */
const WHEEL_LINE_PX = 32;

const DISTANCE_STYLES: readonly CSSProperties[] = Array.from(
  { length: MAX_DISTANCE_STEPS + 1 },
  (_, distance) => ({ "--distance": distance }) as CSSProperties,
);
const DOT_STYLES: readonly CSSProperties[] = [
  { "--n": 0 } as CSSProperties,
  { "--n": 1 } as CSSProperties,
  { "--n": 2 } as CSSProperties,
];

type Position = { index: number; live: boolean; interludeBefore: number | null };
const INITIAL_POSITION: Position = { index: -1, live: false, interludeBefore: null };
type Motion = "follow" | "browse" | "drag";
type Drag = { pointerId: number; startY: number; startOffset: number; moved: boolean };

type Props = {
  lines: readonly LyricLine[];
  clock: Clock;
  showTranslation: boolean;
  onSeek: (ms: number) => void;
  /** 재생 화면이 펼쳐져 보이는지. 접혀 있는 동안은 숨은 ResizeObserver 레이아웃 계산을 건너뛴다. */
  active?: boolean;
  /** 실제로 재생이 진행 중인지. 일시정지 중에는 간주 점의 breathe 애니메이션을 멈춘다. */
  playing?: boolean;
  /** 가사 끝에 덧붙이는 칸(YouTube Music 출처 · 가사 저장 버튼) */
  note?: ReactNode;
};

export const LyricsView = memo(function LyricsView({
  lines,
  clock,
  showTranslation,
  onSeek,
  active = true,
  playing = true,
  note,
}: Props) {
  const viewportRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLOListElement>(null);
  const lineRefs = useRef(new Map<number, HTMLLIElement>());
  const interludeRefs = useRef(new Map<number, HTMLLIElement>());
  const [position, setPosition] = useState<Position>(() => {
    if (lines.length === 0) return INITIAL_POSITION;
    const next = locate(lines, clock.readMs());
    return { index: next.index, live: next.live, interludeBefore: next.interludeBefore };
  });
  const positionRef = useRef<Position>(position);
  const anchorRef = useRef<{ index: number; interlude: boolean }>({ index: 0, interlude: false });
  const offsetRef = useRef(0);
  const browsingRef = useRef(false);
  const browseTimerRef = useRef<number | undefined>(undefined);
  const dragRef = useRef<Drag | null>(null);
  const pointerDownRef = useRef(false);
  const lastPointerEndRef = useRef(0);
  const clearPointerDownRef = useRef<(() => void) | null>(null);
  const [browsing, setBrowsing] = useState(false);

  const anchor = position.interludeBefore ?? Math.max(position.index, 0);
  const hasInterlude = useMemo(() => lines.map((_, i) => interludeGap(lines, i) !== null), [lines]);

  // 가사 줄·간주 시작/끝 전환은 정확한 경계 시각(subscribeCue)에만 깨어난다(평소 0Hz).
  useEffect(
    () =>
      clock.subscribeCue(
        (ms) => nextLyricCueMs(lines, ms),
        (ms) => {
          const next = locate(lines, ms);
          const prev = positionRef.current;
          if (
            prev.index !== next.index ||
            prev.live !== next.live ||
            prev.interludeBefore !== next.interludeBefore
          ) {
            positionRef.current = { index: next.index, live: next.live, interludeBefore: next.interludeBefore };
            setPosition(positionRef.current);
          }
          if (next.interludeBefore !== null) {
            interludeRefs.current
              .get(next.interludeBefore)
              ?.style.setProperty("--progress", String(next.interludeProgress));
          }
        },
      ),
    [clock, lines],
  );

  // 간주 점이 실제로 열려 있는 구간에만 120fps·144fps rAF로 진행률을 부드럽게 채운다.
  // 구간 경계(fromMs/toMs)를 한 번만 계산해 프레임당 이진 탐색·객체 할당 없이 진행률만 갱신한다.
  const activeInterlude = position.interludeBefore;
  useEffect(() => {
    if (activeInterlude === null) return;
    const gap = interludeGap(lines, activeInterlude);
    if (!gap) return;
    const { fromMs, toMs } = gap;
    const span = toMs - fromMs;
    if (span <= 0) return;
    let lastProgress = -1;
    return clock.subscribeFrame((ms) => {
      if (ms < fromMs || ms >= toMs) return;
      const progress = Math.min(1, (ms - fromMs) / span);
      if (progress === lastProgress) return;
      lastProgress = progress;
      interludeRefs.current.get(activeInterlude)?.style.setProperty("--progress", String(progress));
    });
  }, [clock, lines, activeInterlude]);

  const applyOffset = useCallback((px: number, motion: Motion) => {
    const list = listRef.current;
    if (!list) return;
    const snapped = Math.round(px);
    offsetRef.current = snapped;
    if (list.dataset.motion !== motion) list.dataset.motion = motion;
    list.style.transform = `translate3d(0, ${-snapped}px, 0)`;
  }, []);

  const follow = useCallback(() => {
    const viewport = viewportRef.current;
    const { index, interlude } = anchorRef.current;
    const target = (interlude ? interludeRefs : lineRefs).current.get(index);
    if (!viewport || !target) return;
    applyOffset(target.offsetTop - viewport.clientHeight * ANCHOR_RATIO, "follow");
  }, [applyOffset]);

  const clampOffset = useCallback((px: number) => {
    const viewport = viewportRef.current;
    const list = listRef.current;
    if (!viewport || !list) return px;
    const anchorPx = viewport.clientHeight * ANCHOR_RATIO;
    return Math.min(Math.max(px, -anchorPx), list.offsetHeight - anchorPx);
  }, []);

  const resumeFollowing = useCallback(() => {
    window.clearTimeout(browseTimerRef.current);
    if (browsingRef.current) {
      browsingRef.current = false;
      setBrowsing(false);
    }
    follow();
  }, [follow]);

  const scheduleResume = useCallback(() => {
    window.clearTimeout(browseTimerRef.current);
    // 터치 드래그·홀드 중에는 복귀 타이머를 걸지 않고 손을 뗀 뒤부터 센다.
    if (dragRef.current !== null) return;
    browseTimerRef.current = window.setTimeout(resumeFollowing, BROWSE_IDLE_MS);
  }, [resumeFollowing]);

  const startBrowsing = useCallback(() => {
    if (!browsingRef.current) {
      browsingRef.current = true;
      setBrowsing(true);
    }
    scheduleResume();
  }, [scheduleResume]);

  const handleSelectLine = useCallback(
    (startMs: number) => {
      onSeek(startMs);
      resumeFollowing();
    },
    [onSeek, resumeFollowing],
  );

  useEffect(
    () => () => {
      window.clearTimeout(browseTimerRef.current);
      clearPointerDownRef.current?.();
    },
    [],
  );

  // 현재 줄이 바뀌거나 번역 표시가 바뀌거나 패널이 펼쳐지면 위치를 맞춘다.
  useLayoutEffect(() => {
    anchorRef.current = { index: anchor, interlude: position.interludeBefore !== null };
    if (active && !browsingRef.current) follow();
  }, [active, anchor, position.interludeBefore, showTranslation, follow]);

  // 간주 표시가 열리고 닫히는 동안이나 창 크기·글꼴이 바뀔 때 위치를 다시 잡는다(접혀 있으면 건너뛴다).
  useEffect(() => {
    if (!active) return;
    const viewport = viewportRef.current;
    const list = listRef.current;
    if (!viewport || !list) return;
    const observer = new ResizeObserver(() => {
      if (!browsingRef.current) follow();
    });
    observer.observe(viewport);
    observer.observe(list);
    return () => observer.disconnect();
  }, [active, follow]);

  // 좁은 화면에서는 페이지도 스크롤되므로 휠이 페이지까지 넘어가지 않게 막는다.
  useEffect(() => {
    const viewport = viewportRef.current;
    if (!viewport) return;
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const delta = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? event.deltaY * WHEEL_LINE_PX : event.deltaY;
      startBrowsing();
      applyOffset(clampOffset(offsetRef.current + delta), "browse");
    };
    viewport.addEventListener("wheel", onWheel, { passive: false });
    return () => viewport.removeEventListener("wheel", onWheel);
  }, [applyOffset, clampOffset, startBrowsing]);

  // overflow: clip 안에서는 키보드 Tab 초점이 자동으로 스크롤되지 않으므로, 초점을 받은 줄을 직접 뷰포트 기준 위치로 옮긴다.
  const onFocus = useCallback(
    (event: FocusEvent<HTMLOListElement>) => {
      const target = event.target;
      if (!(target instanceof HTMLElement)) return;
      const isPointerFocus =
        (pointerDownRef.current || performance.now() - lastPointerEndRef.current < 100) &&
        !target.matches(":focus-visible");
      if (isPointerFocus) return;
      const item = target.closest("li");
      const viewport = viewportRef.current;
      if (!item || !viewport) return;
      startBrowsing();
      applyOffset(clampOffset(item.offsetTop - viewport.clientHeight * ANCHOR_RATIO), "browse");
    },
    [applyOffset, clampOffset, startBrowsing],
  );

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    clearPointerDownRef.current?.();
    pointerDownRef.current = true;
    const releasePointer = () => {
      pointerDownRef.current = false;
      lastPointerEndRef.current = performance.now();
      window.removeEventListener("pointerup", releasePointer, true);
      window.removeEventListener("pointercancel", releasePointer, true);
      clearPointerDownRef.current = null;
    };
    window.addEventListener("pointerup", releasePointer, true);
    window.addEventListener("pointercancel", releasePointer, true);
    clearPointerDownRef.current = releasePointer;

    if (event.pointerType === "mouse") return;
    // 손가락을 대고 읽는 동안에는 자동 복귀 타이머를 즉시 멈춘다.
    window.clearTimeout(browseTimerRef.current);
    dragRef.current = {
      pointerId: event.pointerId,
      startY: event.clientY,
      startOffset: offsetRef.current,
      moved: false,
    };
  };

  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    const dy = drag.startY - event.clientY;
    if (!drag.moved) {
      if (Math.abs(dy) < DRAG_SLOP_PX) return;
      drag.moved = true;
      // 캡처하면 손을 뗄 때 click이 줄 버튼이 아니라 뷰포트로 가서, 드래그가 탭으로 오인되지 않는다.
      event.currentTarget.setPointerCapture(event.pointerId);
    }
    startBrowsing();
    applyOffset(clampOffset(drag.startOffset + dy), "drag");
  };

  const onPointerEnd = (event: PointerEvent<HTMLDivElement>) => {
    if (dragRef.current?.pointerId !== event.pointerId) return;
    dragRef.current = null;
    if (browsingRef.current) scheduleResume();
  };

  if (lines.length === 0) {
    return <p className={styles.empty}>등록된 가사가 없습니다.</p>;
  }

  return (
    <div
      ref={viewportRef}
      className={styles.viewport}
      data-browsing={browsing || undefined}
      data-playing={(active && playing) || undefined}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerEnd}
      onPointerCancel={onPointerEnd}
      onLostPointerCapture={onPointerEnd}
    >
      <ol ref={listRef} className={styles.list} onFocus={onFocus}>
        {lines.map((line, i) => {
          const active = position.live && position.index === i;
          const distance = Math.min(Math.abs(i - anchor), MAX_DISTANCE_STEPS);
          return (
            <Fragment key={i}>
              {hasInterlude[i] ? (
                <InterludeRow
                  index={i}
                  open={position.interludeBefore === i}
                  distance={distance}
                  interludeRefs={interludeRefs}
                />
              ) : null}
              <LyricRow
                index={i}
                line={line}
                active={active}
                distance={distance}
                showTranslation={showTranslation}
                lineRefs={lineRefs}
                onSelect={handleSelectLine}
              />
            </Fragment>
          );
        })}
        {note ? <li className={styles.syncedNote}>{note}</li> : null}
      </ol>
    </div>
  );
});

const InterludeRow = memo(function InterludeRow({
  index,
  open,
  distance,
  interludeRefs,
}: {
  index: number;
  open: boolean;
  distance: number;
  interludeRefs: RefObject<Map<number, HTMLLIElement>>;
}) {
  const bindRef = useCallback(
    (el: HTMLLIElement | null) => {
      const map = interludeRefs.current;
      if (el) map.set(index, el);
      return () => {
        map.delete(index);
      };
    },
    [index, interludeRefs],
  );

  return (
    <li
      ref={bindRef}
      className={styles.interlude}
      data-open={open || undefined}
      style={DISTANCE_STYLES[distance]}
      aria-hidden="true"
    >
      <span className={styles.clip}>
        <span className={styles.dots}>
          {DOT_STYLES.map((style, n) => (
            <span key={n} className={styles.dot} style={style} />
          ))}
        </span>
      </span>
    </li>
  );
});

const LyricRow = memo(function LyricRow({
  index,
  line,
  active,
  distance,
  showTranslation,
  lineRefs,
  onSelect,
}: {
  index: number;
  line: LyricLine;
  active: boolean;
  distance: number;
  showTranslation: boolean;
  lineRefs: RefObject<Map<number, HTMLLIElement>>;
  onSelect: (startMs: number) => void;
}) {
  const bindRef = useCallback(
    (el: HTMLLIElement | null) => {
      const map = lineRefs.current;
      if (el) map.set(index, el);
      return () => {
        map.delete(index);
      };
    },
    [index, lineRefs],
  );

  return (
    <li ref={bindRef}>
      <button
        type="button"
        className={styles.line}
        data-active={active || undefined}
        aria-current={active || undefined}
        style={DISTANCE_STYLES[distance]}
        onClick={() => onSelect(line.startMs)}
      >
        <span className={styles.text}>{line.text}</span>
        {showTranslation && line.translation ? <span className={styles.translation}>{line.translation}</span> : null}
      </button>
    </li>
  );
});

/**
 * 시각 없는 가사(Song.lyricsSynced가 false, YouTube Music이 주는 가사). 재생에 맞춰 줄을 밝히거나 따라가지 않고 가사 전체를 보인다.
 * 줄에 시각이 없어 눌러서 그 자리로 갈 수도 없으므로, 그냥 스크롤해 읽는 글이다. 연 사이는 띄운다(LyricLine.stanza).
 * `note`는 가사 끝에 덧붙이는 것(가사의 출처, 저장 버튼)이다.
 */
export const PlainLyricsView = memo(function PlainLyricsView({
  lines,
  showTranslation,
  note,
}: Pick<Props, "lines" | "showTranslation"> & { note?: ReactNode }) {
  return (
    <div className={`${styles.viewport} ${styles.plain}`}>
      <div className={styles.plainBody}>
        <ol className={styles.list}>
          {lines.map((line, i) => (
            <li key={i} className={styles.plainLine} data-stanza={line.stanza}>
              <span className={styles.text}>{line.text}</span>
              {showTranslation && line.translation ? <span className={styles.translation}>{line.translation}</span> : null}
            </li>
          ))}
        </ol>
        {note ? <div className={styles.plainNote}>{note}</div> : null}
      </div>
    </div>
  );
});
