import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type MouseEvent,
  type PointerEvent,
} from "react";
import button from "@/components/Button.module.css";
import { MoreHorizontalIcon } from "@/components/icons";
import { MarqueeText, useRowFlow } from "@/components/MarqueeText";
import { PlayingBars } from "@/components/player/PlayingBars";
import { usePlayingState } from "@/components/player/nowPlayingContext";
import type { MenuOrigin } from "@/components/topbar/floatingPlace";
import { trackMeta, type RankTrend, type Track } from "@/lib/song";
import { smallThumbnailUrl } from "@/lib/youtube";
import styles from "./TrackList.module.css";

type Props = {
  tracks: readonly Track[];
  /** 화면을 읽는 프로그램이 읽는 목록 이름 */
  label: string;
  /** 줄을 눌렀다(Enter 포함). */
  onPlay: (index: number) => void;
  /** 있으면 줄을 끌어 순서를 바꾼다(터치는 길게 누른 뒤 끈다). 줄에 초점을 두고 Alt+위아래 화살표를 눌러도 옮긴다. */
  onMove?: (from: number, to: number) => void;
  /** 있으면 줄마다 "…" 버튼이 생기고, 그 버튼이나 줄을 오른쪽 클릭하면 부른다(곡 메뉴 TrackMenu를 여는 데 쓴다). */
  onMenu?: (track: Track, origin: MenuOrigin) => void;
  /** 패널 안처럼 좁은 곳에 넣는 작은 줄 */
  compact?: boolean;
  /** 차트(Top 100 등)처럼 곡 왼쪽에 1부터 시작하는 순위 번호를 표시할지 */
  numbered?: boolean;
};

/**
 * 곡 목록(현재 재생목록, 플레이리스트의 곡). 줄을 누르면 그 곡을 재생하고, 지금 곡의 줄은 썸네일에 표시를 덮는다(aria-current).
 * 위아래 화살표로 줄을 옮겨 다닌다. 줄 끝의 메뉴 버튼은 넘긴 동작이 있을 때만 생긴다.
 */
export const TrackList = memo(function TrackList({
  tracks,
  label,
  onPlay,
  onMove,
  onMenu,
  compact = false,
  numbered = false,
}: Props) {
  const listRef = useRef<HTMLOListElement>(null);
  const reorder = useReorder(listRef, tracks, onMove);

  // 호출 측이 매 렌더마다 새 인라인 콜백을 넘겨도 memo(Row)가 깨지지 않도록 최신 ref로 감싼 안정 콜백을 전달한다.
  const onPlayRef = useRef(onPlay);
  const onMenuRef = useRef(onMenu);
  useLayoutEffect(() => {
    onPlayRef.current = onPlay;
    onMenuRef.current = onMenu;
  });
  const handlePlay = useCallback((index: number) => onPlayRef.current(index), []);
  const handleMenu = useCallback((track: Track, origin: MenuOrigin) => onMenuRef.current?.(track, origin), []);
  const hasMenu = onMenu !== undefined;
  const reorderable = onMove !== undefined;

  const onKeyDown = (event: KeyboardEvent<HTMLOListElement>) => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    if (!(event.target instanceof HTMLElement) || !event.target.matches("[data-row-main]")) return;
    const mains = [...event.currentTarget.querySelectorAll<HTMLElement>("[data-row-main]")];
    const at = mains.indexOf(event.target);
    const to = at + (event.key === "ArrowDown" ? 1 : -1);
    if (event.altKey) {
      if (!onMove) return;
      event.preventDefault();
      reorder.moveByKey(at, to);
      return;
    }
    // 끝 줄에서는 아무것도 하지 않는다.
    const next = mains[to];
    if (!next) return;
    event.preventDefault();
    next.focus();
  };

  return (
    <div className={styles.box}>
      <ol
        ref={listRef}
        className={compact ? `${styles.list} ${styles.compact}` : styles.list}
        aria-label={label}
        data-reorder={reorderable ? "" : undefined}
        data-dragging={reorder.dragging || undefined}
        onKeyDown={onKeyDown}
        {...(reorderable ? reorder.listDragProps : undefined)}
      >
        {tracks.map((track, index) => (
          <Row
            key={track.videoId}
            track={track}
            index={index}
            rank={numbered ? (track.rank ?? index + 1) : undefined}
            rankTrend={numbered ? track.rankTrend : undefined}
            style={reorder.rowStyle(index)}
            dragged={reorder.draggedIndex === index}
            reorderable={reorderable}
            onPlay={handlePlay}
            onMenu={hasMenu ? handleMenu : undefined}
            isDragging={reorder.isDragging}
          />
        ))}
      </ol>
      {/* 키보드로 순서를 바꾸면 화면을 읽는 프로그램에 새 자리를 알린다. */}
      <p className={styles.announce} role="status">
        {reorder.announcement}
      </p>
    </div>
  );
});

type ListDragProps = {
  onPointerDown: (event: PointerEvent<HTMLOListElement>) => void;
  onPointerMove: (event: PointerEvent<HTMLOListElement>) => void;
  onPointerUp: (event: PointerEvent<HTMLOListElement>) => void;
  onPointerCancel: (event: PointerEvent<HTMLOListElement>) => void;
  onLostPointerCapture: (event: PointerEvent<HTMLOListElement>) => void;
  onClickCapture: (event: MouseEvent<HTMLOListElement>) => void;
};

type RowProps = {
  track: Track;
  index: number;
  /** 차트 순위 번호(1부터 시작). 지정할 때만 썸네일 왼쪽에 표시한다. */
  rank: number | undefined;
  /** 차트 순위 변동 방향(상승·하락·유지) */
  rankTrend: RankTrend | undefined;
  style: CSSProperties | undefined;
  /** 끌려 다니는 중인 줄 */
  dragged: boolean;
  /** 순서를 바꿀 수 있는 목록인지 */
  reorderable: boolean;
  onPlay: (index: number) => void;
  onMenu: ((track: Track, origin: MenuOrigin) => void) | undefined;
  /** 지금 이 목록의 줄을 끌고 있는지 */
  isDragging: () => boolean;
};

/** 차트 순위 변동 표시: 상승(▲), 하락(▼), 유지(•). 셋 다 8×6 격자로 맞춰 줄마다 순위 숫자 기준선이 같다. */
function RankTrendMark({ trend }: { trend: RankTrend }) {
  return (
    <svg className={styles.trend} data-trend={trend} viewBox="0 0 8 6" width="8" height="6" aria-hidden="true">
      {trend === "up" ? (
        <path d="M4 0.8 L7.2 5.2 H0.8 Z" fill="currentColor" />
      ) : trend === "down" ? (
        <path d="M4 5.2 L7.2 0.8 H0.8 Z" fill="currentColor" />
      ) : (
        <circle cx="4" cy="3" r="1.5" fill="currentColor" />
      )}
    </svg>
  );
}

/** 곡 한 줄. 긴 제목은 마우스를 올리거나 키보드로 고른 줄만 흐른다. 지금 곡인지는 줄이 직접 읽어, 곡이 바뀌어도 그 줄만 다시 그린다. */
const Row = memo(function Row({
  track,
  index,
  rank,
  rankTrend,
  style,
  dragged,
  reorderable,
  onPlay,
  onMenu,
  isDragging,
}: RowProps) {
  const playing = usePlayingState(track.videoId);
  const flow = useRowFlow();
  return (
    <li
      className={styles.row}
      style={style}
      data-dragged={dragged || undefined}
      aria-current={playing === null ? undefined : "true"}
      onContextMenu={(event) => {
        // 터치로 길게 눌러 끌기 시작하면 브라우저가 이 신호(길게 누르기 메뉴)도 보낸다. 끄는 중에는 어떤 메뉴도 띄우지 않는다.
        if (isDragging()) {
          event.preventDefault();
          return;
        }
        if (!onMenu) return;
        event.preventDefault();
        onMenu(track, { x: event.clientX, y: event.clientY });
      }}
    >
      <button
        type="button"
        className={styles.main}
        data-row-main=""
        aria-keyshortcuts={reorderable ? "Alt+ArrowUp Alt+ArrowDown" : undefined}
        onClick={() => onPlay(index)}
        {...flow.handlers}
      >
        {rank !== undefined ? (
          <span className={styles.rank} data-top={rank <= 3 ? "" : undefined} aria-hidden="true">
            <span className={styles.rankNum}>{rank}</span>
            {rankTrend ? <RankTrendMark trend={rankTrend} /> : null}
          </span>
        ) : null}
        <span className={styles.thumbBox}>
          <img className={styles.thumb} src={smallThumbnailUrl(track.videoId)} alt="" loading="lazy" decoding="async" draggable={false} />
          {playing === null ? null : <PlayingBars playing={playing} />}
        </span>
        <span className={styles.text}>
          <span className={styles.title}>
            <MarqueeText text={track.title} singleLine flowing={flow.flowing} />
          </span>
          <span className={styles.meta}>{trackMeta(track)}</span>
        </span>
      </button>
      {onMenu ? (
        <button
          type="button"
          className={`${button.icon} ${button.muted} ${styles.action}`}
          aria-label={`${track.title} 더보기`}
          aria-haspopup="menu"
          data-tooltip="더보기"
          onClick={(event) => onMenu(track, event.currentTarget)}
        >
          <MoreHorizontalIcon />
        </button>
      ) : null}
    </li>
  );
});

/** 끄는 중인 줄: from번째 줄(videoId)이 to번째 자리에 놓일 예정. 지나친 줄들은 span만큼 비켜난다. 끄는 줄 자체의 translate3d는 DOM에 직접 적용해 120Hz 재렌더를 피한다. */
type Drag = { videoId: string; from: number; to: number; span: number };

/** 줄을 눌렀지만 아직 끌기는 아니다. 마우스는 조금 움직이면, 터치는 잠깐 누르고 있으면(timer) 끌기가 된다. */
type Pending = {
  pointerId: number;
  index: number;
  videoId: string;
  row: HTMLLIElement;
  startX: number;
  startY: number;
  /** 터치에서 길게 누르기를 기다리는 타이머. 마우스·펜은 null이다. */
  timer: number | null;
};

type DragSession = {
  pointerId: number;
  /** 끄는 곡. 끄는 사이 목록이 바뀌어 그 자리에 다른 곡이 왔는지 본다. */
  videoId: string;
  row: HTMLLIElement;
  from: number;
  lastTo: number;
  startY: number;
  lastY: number;
  /**
   * 끌기 시작한 순간 줄들의 자리(화면 좌표). 끄는 줄이 어느 줄을 지나쳤는지, 어디까지 갈 수 있는지를 여기서 센다.
   * 줄 높이가 서로 달라도 된다(현재 재생목록은 지금 곡의 줄 위아래를 띄운다).
   */
  rows: readonly DOMRect[];
  /** 끄는 줄이 차지하던 높이(위아래 바깥 여백 포함). 지나친 줄들이 이만큼 비켜난다. */
  span: number;
  /** 목록을 스크롤하는 칸(패널 안의 목록, 페이지). 끄는 동안 가장자리에 가면 이 칸을 스크롤한다. */
  scroller: HTMLElement | null;
  /** 끌기 시작 시점에 잰 스크롤 칸 경계. 프레임마다 getBoundingClientRect()를 부르지 않는다. */
  scrollerRect: DOMRect | null;
  startScroll: number;
  frame: number;
  lastFrame: number;
  scrollCarry: number;
};

/** 마우스·펜은 이만큼 움직여야 끌기다(그 전에 놓으면 재생하는 클릭이다). 터치는 길게 누르기 전에 이만큼 움직이면 스크롤이다. */
const DRAG_SLOP_PX = 6;
/** 터치는 이만큼 누르고 있어야 끌기다. 바로 쓸면 목록이 스크롤된다. */
const LONG_PRESS_MS = 350;
/** 끌기를 마친 뒤 이 시간 안에 오는 클릭은 끌기에 딸린 것으로 보고 무시한다. */
const CLICK_AFTER_DRAG_MS = 400;
/** 스크롤 칸 가장자리에서 이 안으로 들어오면 그쪽으로 스크롤한다. */
const SCROLL_EDGE_PX = 64;
const SCROLL_MAX_PX_PER_FRAME = 14;

function scrollParent(element: HTMLElement): HTMLElement | null {
  for (let node = element.parentElement; node; node = node.parentElement) {
    const { overflowY } = getComputedStyle(node);
    if (overflowY === "auto" || overflowY === "scroll") return node;
  }
  return null;
}

/**
 * 줄을 잡아 끌어 순서를 바꾼다(손잡이가 따로 없다. 줄 어디든 잡는다. 줄 끝의 버튼은 빼고).
 * 끄는 줄은 손가락을 따라가고, 지나친 줄들은 한 칸씩 비켜난다. 놓을 때 한 번만 옮긴다(onMove).
 * - 마우스·펜: 누른 채 조금 움직이면 끌기다. 움직이지 않고 놓으면 그대로 줄을 누른 것(재생)이다.
 * - 터치: 줄을 쓸면 목록이 스크롤되어야 하므로 잠깐 누르고 있다가 끈다.
 * - 키보드: 줄에 초점을 두고 Alt+위아래 화살표를 누르면 한 칸씩 옮긴다(moveByKey).
 * 줄 높이가 서로 달라도 된다(끌기 시작할 때 줄마다 자리를 잰다). 끄는 동안 스크롤 칸 가장자리에 가면 그쪽으로 스크롤한다.
 */
function useReorder(
  listRef: { readonly current: HTMLOListElement | null },
  tracks: readonly Track[],
  onMove: ((from: number, to: number) => void) | undefined,
) {
  const [dragState, setDrag] = useState<Drag | null>(null);
  // 끄는 사이 목록이 바뀌어(다른 탭에서 고침) 그 자리에 다른 곡이 왔으면 끌기를 없던 일로 한다.
  const drag = dragState !== null && tracks[dragState.from]?.videoId === dragState.videoId ? dragState : null;
  const pendingRef = useRef<Pending | null>(null);
  const sessionRef = useRef<DragSession | null>(null);
  const tracksRef = useRef(tracks);
  const onMoveRef = useRef(onMove);
  useLayoutEffect(() => {
    tracksRef.current = tracks;
    onMoveRef.current = onMove;
    const session = sessionRef.current;
    if (session && tracks[session.from]?.videoId !== session.videoId) {
      cancelAnimationFrame(session.frame);
      session.row.style.transform = "";
      sessionRef.current = null;
    }
  });
  /** 끌기를 끝낸 뒤 이 시각까지 따라오는 클릭(줄 재생)을 한 번 무시한다. 터치는 놓은 뒤 클릭이 조금 늦게 올 수 있다. */
  const suppressClickUntilRef = useRef(0);
  // 끄는 도중 목록이 사라지거나 숨겨지면 놓는 신호를 받지 못한다. 가장자리 스크롤을 멈추고 끌기를 거둔다.
  useEffect(
    () => () => {
      if (pendingRef.current?.timer != null) window.clearTimeout(pendingRef.current.timer);
      pendingRef.current = null;
      const session = sessionRef.current;
      if (!session) return;
      cancelAnimationFrame(session.frame);
      session.row.style.transform = "";
      sessionRef.current = null;
      setDrag(null);
    },
    [],
  );

  // 터치로 끄는 동안 목록이 따라 스크롤되지 않게 한다. 브라우저는 손가락이 닿을 때 막을 수 있는(passive가 아닌) 듣는 쪽이
  // 있어야 도중의 preventDefault를 받아 주므로, 끌기를 시작할 때가 아니라 처음부터 달아 둔다.
  const enabled = onMove !== undefined;
  useEffect(() => {
    const list = listRef.current;
    if (!list || !enabled) return;
    const block = (event: TouchEvent) => {
      if (sessionRef.current && event.cancelable) event.preventDefault();
    };
    list.addEventListener("touchmove", block, { passive: false });
    return () => list.removeEventListener("touchmove", block);
  }, [listRef, enabled]);

  const [announcement, setAnnouncement] = useState("");
  /** 키보드로 옮긴 줄의 새 자리. 옮긴 뒤 그 줄로 초점을 돌린다(줄이 DOM에서 옮겨지며 초점을 잃는다). */
  const refocusRef = useRef<number | null>(null);
  const count = tracks.length;

  useLayoutEffect(() => {
    const index = refocusRef.current;
    if (index === null) return;
    refocusRef.current = null;
    listRef.current?.children[index]?.querySelector<HTMLElement>("[data-row-main]")?.focus();
  }, [listRef, tracks]);

  // 줄마다 6개의 핸들러 클로저를 새로 만들지 않고 <ol> 한 곳에서 이벤트를 위임한다.
  const listDragProps = useMemo<ListDragProps>(() => {
    /** 지금 손가락 위치에서 끄는 줄이 움직인 거리. 목록 밖으로는 나가지 않는다. */
    const offsetOf = (session: DragSession) => {
      const own = session.rows[session.from];
      const first = session.rows[0];
      const last = session.rows.at(-1);
      if (!own || !first || !last) return 0;
      const scrolled = (session.scroller?.scrollTop ?? 0) - session.startScroll;
      const offset = session.lastY - session.startY + scrolled;
      return Math.min(Math.max(offset, first.top - own.top), last.bottom - own.bottom);
    };

    /** offset만큼 움직인 끄는 줄이 놓일 자리. 끄는 줄의 앞쪽 끝이 이웃 줄의 가운데를 넘으면 그 줄과 자리를 바꾼다. */
    const targetOf = (session: DragSession, offset: number) => {
      const { rows, from } = session;
      const own = rows[from];
      if (!own) return from;
      // 목록 끝을 넘은 자리는 NaN이라 어떤 비교도 거짓이 되어 거기서 멈춘다.
      const middle = (index: number) => {
        const row = rows[index];
        return row ? (row.top + row.bottom) / 2 : NaN;
      };
      let to = from;
      if (offset > 0) while (own.bottom + offset > middle(to + 1)) to += 1;
      else while (own.top + offset < middle(to - 1)) to -= 1;
      return to;
    };

    const paint = (session: DragSession) => {
      const offset = offsetOf(session);
      session.row.style.transform = `translate3d(0, ${offset}px, 0)`;
      const to = targetOf(session, offset);
      if (session.lastTo !== to) {
        session.lastTo = to;
        setDrag({ videoId: session.videoId, from: session.from, to, span: session.span });
      }
    };

    const tick = (now: number) => {
      const session = sessionRef.current;
      if (!session) return;
      const dtMs = Math.min(Math.max(now - session.lastFrame, 0), 50);
      session.lastFrame = now;
      if (session.scroller && session.scrollerRect) {
        const rect = session.scrollerRect;
        const above = session.lastY - (rect.top + SCROLL_EDGE_PX);
        const below = session.lastY - (rect.bottom - SCROLL_EDGE_PX);
        const push = above < 0 ? above : below > 0 ? below : 0;
        if (push !== 0) {
          // 60Hz 기준 한 프레임 양을 경과 시간(dt)에 비례시켜 120Hz·144Hz·240Hz에서도 동일한 초당 속도로 부드럽게 스크롤한다.
          const scale = dtMs / (1000 / 60);
          session.scrollCarry += Math.min(Math.max(push / 4, -SCROLL_MAX_PX_PER_FRAME), SCROLL_MAX_PX_PER_FRAME) * scale;
          const step = Math.trunc(session.scrollCarry);
          if (step !== 0) {
            session.scrollCarry -= step;
            const before = session.scroller.scrollTop;
            session.scroller.scrollTop += step;
            if (session.scroller.scrollTop !== before) paint(session);
          }
        } else {
          session.scrollCarry = 0;
        }
      }
      session.frame = requestAnimationFrame(tick);
    };

    const dropPending = () => {
      if (pendingRef.current?.timer != null) window.clearTimeout(pendingRef.current.timer);
      pendingRef.current = null;
    };

    /** 누르고 있던 줄을 끌기 시작한다. */
    const begin = (pending: Pending, clientY: number) => {
      dropPending();
      const list = listRef.current;
      const { row, index } = pending;
      // 길게 누르기를 기다리는 사이 목록이 바뀌어 그 줄이 그 자리에 없으면 그만둔다.
      if (!list || list.children[index] !== row) return;
      const margins = getComputedStyle(row);
      const span = row.offsetHeight + parseFloat(margins.marginTop) + parseFloat(margins.marginBottom);
      if (!(span > 0)) return;
      try {
        row.setPointerCapture(pending.pointerId);
      } catch {
        // 그사이 손을 뗐다(놓는 신호를 받지 못했다).
        return;
      }
      window.getSelection()?.removeAllRanges();
      const scroller = scrollParent(list);
      const session: DragSession = {
        pointerId: pending.pointerId,
        videoId: pending.videoId,
        row,
        from: index,
        lastTo: -1,
        startY: pending.startY,
        lastY: clientY,
        rows: [...list.children].map((child) => child.getBoundingClientRect()),
        span,
        scroller,
        scrollerRect: scroller ? scroller.getBoundingClientRect() : null,
        startScroll: scroller?.scrollTop ?? 0,
        frame: 0,
        lastFrame: performance.now(),
        scrollCarry: 0,
      };
      sessionRef.current = session;
      session.frame = requestAnimationFrame(tick);
      paint(session);
    };

    const finish = (pointerId: number, commit: boolean) => {
      const session = sessionRef.current;
      if (!session || session.pointerId !== pointerId) return;
      sessionRef.current = null;
      cancelAnimationFrame(session.frame);
      session.row.style.transform = "";
      setDrag(null);
      suppressClickUntilRef.current = performance.now() + CLICK_AFTER_DRAG_MS;
      const to = targetOf(session, offsetOf(session));
      if (commit && to !== session.from && tracksRef.current[session.from]?.videoId === session.videoId) {
        onMoveRef.current?.(session.from, to);
      }
    };

    return {
      onPointerDown: (event) => {
        // 새로 눌렀으니 앞선 끌기의 클릭 막기는 끝난다.
        suppressClickUntilRef.current = 0;
        dropPending();
        const list = listRef.current;
        if (!list || !onMoveRef.current || event.button !== 0 || !event.isPrimary) return;
        // 줄 끝의 버튼(메뉴, 빼기)은 그대로 눌린다.
        if (event.target instanceof Element && event.target.closest("button:not([data-row-main])")) return;
        let node: Element | null = event.target instanceof Element ? event.target : null;
        while (node && node.parentElement !== list) node = node.parentElement;
        if (!(node instanceof HTMLLIElement)) return;
        const index = Array.prototype.indexOf.call(list.children, node);
        const currentTracks = tracksRef.current;
        const track = currentTracks[index];
        if (!track) return;
        const unfinished = sessionRef.current;
        if (unfinished) {
          if (currentTracks[unfinished.from]?.videoId === unfinished.videoId) return;
          // 끌던 줄이 목록에서 사라져(다른 탭에서 뺌) 놓는 신호를 받지 못한 끌기다. 치우고 새로 시작한다.
          cancelAnimationFrame(unfinished.frame);
          unfinished.row.style.transform = "";
          sessionRef.current = null;
        }
        const pending: Pending = {
          pointerId: event.pointerId,
          index,
          videoId: track.videoId,
          row: node,
          startX: event.clientX,
          startY: event.clientY,
          timer: null,
        };
        if (event.pointerType === "touch") {
          pending.timer = window.setTimeout(() => begin(pending, pending.startY), LONG_PRESS_MS);
        }
        pendingRef.current = pending;
      },
      onPointerMove: (event) => {
        const session = sessionRef.current;
        if (session?.pointerId === event.pointerId) {
          session.lastY = event.clientY;
          paint(session);
          return;
        }
        const pending = pendingRef.current;
        if (!pending || pending.pointerId !== event.pointerId) return;
        // 버튼을 뗀 마우스(창 밖에서 놓아 놓친 경우)는 끌기가 아니다.
        if (event.pointerType === "mouse" && event.buttons === 0) {
          dropPending();
          return;
        }
        if (Math.hypot(event.clientX - pending.startX, event.clientY - pending.startY) < DRAG_SLOP_PX) return;
        // 터치: 누르고 있지 않고 쓸었다. 스크롤에 맡긴다.
        if (pending.timer !== null) dropPending();
        else begin(pending, event.clientY);
      },
      onPointerUp: (event) => {
        dropPending();
        finish(event.pointerId, true);
      },
      onPointerCancel: (event) => {
        dropPending();
        finish(event.pointerId, false);
      },
      // 놓기 전에 포인터를 놓친 경우. 정상적으로 놓았으면 이미 끝난 뒤라 아무 일도 없다.
      onLostPointerCapture: (event) => finish(event.pointerId, false),
      onClickCapture: (event) => {
        if (performance.now() >= suppressClickUntilRef.current) return;
        suppressClickUntilRef.current = 0;
        event.stopPropagation();
        event.preventDefault();
      },
    };
  }, [listRef]);

  /** from번째 줄을 to번째로 옮긴다(Alt+위아래 화살표). 목록 밖이면 아무 일도 없다. */
  const moveByKey = (from: number, to: number) => {
    const track = tracks[from];
    if (!track || to < 0 || to >= count) return;
    refocusRef.current = to;
    setAnnouncement(`${track.title}: ${count}곡 중 ${to + 1}번째`);
    onMove?.(from, to);
  };

  // 비켜나는 줄들의 transform 객체를 span당 한 번만 만들어, 드래그 중 끄는 줄 외에는 memo(Row)를 깨지 않는다.
  const dragSpan = drag?.span ?? 0;
  const shiftStyles = useMemo(
    () =>
      dragSpan > 0
        ? {
            up: { transform: `translate3d(0, ${-dragSpan}px, 0)` } as CSSProperties,
            down: { transform: `translate3d(0, ${dragSpan}px, 0)` } as CSSProperties,
          }
        : null,
    [dragSpan],
  );

  /** 끄는 줄이 지나친 줄들은 그 자리를 비워 한 칸씩 물러난다(끄는 줄 자체는 DOM transform으로 직접 이동). */
  const rowStyle = (index: number): CSSProperties | undefined => {
    if (!drag || !shiftStyles) return undefined;
    if (index === drag.from) return undefined;
    if (index > drag.from && index <= drag.to) return shiftStyles.up;
    if (index < drag.from && index >= drag.to) return shiftStyles.down;
    return undefined;
  };

  const isDragging = useCallback(() => sessionRef.current !== null, []);

  return {
    dragging: drag !== null,
    draggedIndex: drag?.from ?? -1,
    announcement,
    listDragProps,
    rowStyle,
    moveByKey,
    isDragging,
  };
}
