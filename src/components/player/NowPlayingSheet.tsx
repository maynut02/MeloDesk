import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent,
} from "react";
import { RenderBoundary } from "@/components/RenderBoundary";
import { api } from "@/lib/api";
import { toggleSidePanel } from "@/lib/settings";
import { useDockable } from "@/lib/sidePanels";
import type { Song } from "@/lib/song";
import { MiniPlayer } from "./MiniPlayer";
import { publishPlaying, useNowPlaying, useQueue } from "./nowPlayingContext";
import { QueuePanel, type QueuePanelHandle } from "./QueuePanel";
import { useAlbumColors } from "./useAlbumColors";
import { usePlaybackClock } from "./usePlaybackClock";
import { usePlayer, type Player } from "./usePlayer";
import { useTrackSkip } from "./useTrackSkip";
import styles from "./NowPlayingSheet.module.css";

const loadSongPlayer = () => import("./SongPlayer").then((mod) => ({ default: mod.SongPlayer }));
const LazySongPlayer = lazy(loadSongPlayer);
let songPlayerPreloaded = false;

function preloadSongPlayer(): void {
  if (songPlayerPreloaded) return;
  songPlayerPreloaded = true;
  void loadSongPlayer().catch(() => {
    songPlayerPreloaded = false;
  });
}

type Props = {
  song: Song;
  expanded: boolean;
  onExpand: () => void;
  onCollapse: () => void;
  /** 지금 곡을 다시 틀어 달라는 요청 번호. 바뀌면 멈춰 있거나 끝난 곡의 재생을 시작한다. */
  playRequest: number;
  /** 플레이어를 만들자마자 재생할지. 되살린 목록의 곡을 띄워만 둘 때는 끈다. */
  autoplay: boolean;
};

/** 아래로 이만큼 움직여야 끌기로 본다. 그 전에는 클릭(앨범아트 재생/일시정지 등)이다. */
const DRAG_SLOP_PX = 8;
/** 상단 제목 표시줄(--topbar-height = 3.5rem = 56px) 영역에서는 창 끌기(bridge.ts)와 경합하지 않도록 시트 끌기를 시작하지 않는다. */
const TITLEBAR_HEIGHT_PX = 56;
/** 이만큼 넘게 끌어내리거나 빠르게 놓으면 접는다. 아니면 제자리로 돌아간다. */
const COLLAPSE_DISTANCE_PX = 120;
const COLLAPSE_VELOCITY_PX_PER_MS = 0.5;
/** 마지막 움직임 뒤 이만큼 멈췄다 놓으면 빠르기를 보지 않는다. */
const RELEASE_IDLE_MS = 100;
/** 끌기를 마친 뒤 이 시간 안에 오는 클릭은 끌기에 딸린 것으로 보고 무시한다. */
const CLICK_AFTER_DRAG_MS = 400;
/** 폭이 이만큼 그대로이면 다 바뀐 것으로 보고 버튼·알약 비율을 다시 잰다. */
const SCALE_SETTLE_MS = 150;
/**
 * 여기서 시작한 끌기는 받지 않는다: 상단 제목 표시줄(header), 입력 요소(막대 포함), 링크(브라우저 링크 끌기), 펼친 메뉴·검색 목록, 대화상자.
 * 버튼에서 시작한 끌기는 받는다. 끌기를 마치면 따라오는 클릭을 무시하므로 버튼이 눌리지 않는다.
 */
const NO_DRAG = "header, a, input, textarea, select, [contenteditable], [role='menu'], [role='listbox'], dialog, [data-no-sheet-drag]";
/** 터치로 스스로 끌어 넘기는 곳(가사). 마우스 끌기는 받는다. */
const TOUCH_SCROLL = "[data-touch-scroll]";

type DragMetrics = {
  sheetEnd: number;
  growStart: number;
  growSpan: number;
  buttonHeight: number;
  pillHeight: number;
  space: number;
};

type Drag = {
  pointerId: number;
  startX: number;
  startY: number;
  lastY: number;
  lastTime: number;
  velocity: number;
  engaged: boolean;
  /** 끌기 시작 시점에 한 번만 잰 CSS·레이아웃 치수. 매 pointermove마다 getComputedStyle·getBoundingClientRect를 피한다. */
  metrics: DragMetrics | null;
};

/**
 * 재생 패널. 화면 전체를 덮는 한 장이고, 접히면 아래 가운데의 접기 버튼으로 빨려 들어가고, 그 버튼이 커져 알약(미니 플레이어)이 된다.
 * 줄어든 정도(--fold, 0 펼침 ~ 1 접힘) 하나로 패널의 자르기(clip-path), 내용의 크기, 미니 플레이어의 모양과 내용을 함께 정한다.
 * 소리는 Rust 오디오 엔진이 내므로 패널을 접거나 숨겨도 재생은 이어진다.
 * 펼친 패널은 빈 곳을 아래로 끌어내리면 손가락을 따라 줄어들다가 놓으면 접히거나 돌아간다.
 * 미니 플레이어는 패널 밖 같은 자리에 따로 둔다. clip-path가 걸린 패널 안에서는 뒤 페이지를 흐리는 backdrop-filter가 페이지를 보지 못한다.
 */
export function NowPlayingSheet({ song, expanded, onExpand, onCollapse, playRequest, autoplay }: Props) {
  const { tracks, index: queueIndex, repeat, queueLoad } = useQueue();
  const waiting = !!queueLoad && queueIndex === tracks.length - 1;
  const { skip } = useNowPlaying();
  // 곡이 끝나면 현재 재생목록의 다음 곡으로 넘어간다.
  const onEnded = useCallback(() => {
    skip(1, true);
  }, [skip]);
  const fallbackDurationSec =
    song.info?.durationSec ??
    (tracks[queueIndex]?.videoId === song.videoId ? tracks[queueIndex].durationSec : null) ??
    0;
  const player = usePlayer(song.videoId, {
    loop: repeat === "one" || (!waiting && repeat === "all" && tracks.length < 2),
    onEnded: waiting ? null : onEnded,
    playRequest,
    autoplay,
    fallbackDurationMs: fallbackDurationSec > 0 ? fallbackDurationSec * 1000 : 0,
  });
  // 키보드의 미디어 키(다음·이전 곡)는 재생 엔진이 받아 넘겨준다. 화면의 이전·다음 버튼과 같게 움직인다.
  const { next, previous } = useTrackSkip(player);
  useEffect(() => api.onPlayerKey((key) => (key === "next" ? next() : previous())), [next, previous]);
  useLayoutEffect(() => publishPlaying(song.videoId, player.playing), [song.videoId, player.playing]);
  useLayoutEffect(() => () => publishPlaying(null, false), []);

  // 화면만 복구한다. 재생 엔진 구독·미디어 키·재생 위치는 다시 만들지 않는다.
  return (
    <RenderBoundary scope="player" onClose={expanded ? onCollapse : undefined}>
      <SheetView song={song} expanded={expanded} onExpand={onExpand} onCollapse={onCollapse} player={player} />
    </RenderBoundary>
  );
}

type ViewProps = Pick<Props, "song" | "expanded" | "onExpand" | "onCollapse"> & { player: Player };

function SheetView({ song, expanded, onExpand, onCollapse, player }: ViewProps) {
  const rootRef = useRef<HTMLDivElement>(null);
  const sheetRef = useRef<HTMLDivElement>(null);
  const fullRef = useRef<HTMLDivElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const miniRef = useRef<HTMLDivElement>(null);
  /**
   * 현재 재생목록.
   * - 재생 화면이 펼쳐진 동안에는 왼쪽 영역에서 모바일 앱처럼 앨범아트·컨트롤러를 위로 밀어 올리고 아래에 서랍(현재 재생목록·관련 항목)을 펼친다.
   * - 접혀 있는 동안: 창이 넓으면 오른쪽 고정 패널(QueueDock), 좁으면 미니 플레이어 위 팝오버(QueuePanel)를 연다.
   */
  const queueRef = useRef<QueuePanelHandle>(null);
  const [drawerOpen, setDrawerOpen] = useState(false);
  if (!expanded && drawerOpen) setDrawerOpen(false);
  // 접힌 초기 상태에서는 SongPlayer 청크·DOM을 마운트하지 않아 초기 로드·메모리를 줄이고(0 CLS), 펼치는 순간 즉시 올린다.
  const [songPlayerMounted, setSongPlayerMounted] = useState(expanded);
  if (expanded && !songPlayerMounted) setSongPlayerMounted(true);
  const handleExpand = useCallback(() => {
    preloadSongPlayer();
    onExpand();
  }, [onExpand]);
  const docking = useDockable() && !expanded;
  const toggleDrawer = useCallback(() => setDrawerOpen((value) => !value), []);
  const toggleQueue = useCallback(
    (button?: HTMLButtonElement) => {
      if (expanded) {
        setDrawerOpen((value) => !value);
        return;
      }
      if (docking) {
        toggleSidePanel("queue");
        return;
      }
      // 단축키로 열면 미니 플레이어의 버튼에서 펼친다. 감춰져 있으면 미니 플레이어 위에 띄운다.
      const found = miniRef.current?.querySelector<HTMLButtonElement>("[data-queue-button]");
      const origin = button ?? (found && found.getClientRects().length > 0 ? found : miniRef.current);
      if (origin) queueRef.current?.toggle(origin);
    },
    [expanded, docking],
  );
  const dragRef = useRef<Drag | null>(null);
  const [dragging, setDragging] = useState(false);
  /** 끌기를 끝낸 뒤 이 시각까지 따라오는 클릭(앨범아트 재생/일시정지 등)을 한 번 무시한다. 터치는 놓은 뒤 클릭이 조금 늦게 올 수 있다. */
  const suppressClickUntilRef = useRef(0);
  const { advancing, clockVersion } = player;
  // 펼친 동안은 재생 화면의 시계만, 접힌 동안은 미니 플레이어의 시계만 켠다(숨은 패널의 가사·진행 막대 리스너를 깨우지 않는다).
  // 끌기 중에는 두 패널이 동시에 보이므로 둘 다 동기화한다.
  const sheetClock = usePlaybackClock(player.readMs, advancing && expanded, clockVersion, expanded || dragging);
  const miniClock = usePlaybackClock(player.readMs, advancing && !expanded, clockVersion, !expanded || dragging);
  const colors = useAlbumColors(song.videoId);

  // 미니 플레이어가 페이지 아래를 가리지 않도록 페이지가 그만큼 아래 여백을 두게 한다(globals.css의 --now-playing-space).
  // 첫 페인트 전에 동기 적용해 시작 시 하단 여백·스크롤 페이드 점프를 막는다.
  useLayoutEffect(() => {
    const root = document.documentElement;
    root.dataset.nowPlaying = "";
    return () => {
      delete root.dataset.nowPlaying;
    };
  }, []);

  // 펼친 동안은 창 옆의 패널까지 덮는다. 페이지 가운데에 맞춰 둔 것(알림)이 그동안은 창 가운데로 돌아오게 알린다(Toast.module.css).
  useLayoutEffect(() => {
    document.documentElement.toggleAttribute("data-player-expanded", expanded);
    return () => document.documentElement.removeAttribute("data-player-expanded");
  }, [expanded]);

  // 펼친 동안은 패널 밖의 메뉴·말풍선 바탕(<html>의 --surface)도 이 곡의 배경 색에 맞춘다. 접으면 페이지 기본 색으로 돌아간다.
  // 값은 패널이 창을 다 덮은 뒤에 바뀐다(globals.css).
  const surface = expanded ? colors?.surface : undefined;
  useEffect(() => {
    if (!surface) return;
    const root = document.documentElement;
    root.style.setProperty("--surface", surface);
    return () => {
      if (root.style.getPropertyValue("--surface") === surface) root.style.removeProperty("--surface");
    };
  }, [surface]);

  // 대화상자가 열린 채로 패널이 접히거나 펼쳐지면(뒤로·앞으로 가기 등) 숨은 쪽(펼친 화면 또는 미니 플레이어)의
  // 보이지 않는 대화상자가 화면을 막는다. 숨는 쪽의 대화상자를 닫는다.
  useEffect(() => {
    const hidden = expanded ? miniRef.current : sheetRef.current;
    for (const dialog of hidden?.querySelectorAll<HTMLDialogElement>("dialog[open]") ?? []) dialog.close();
  }, [expanded]);

  // 접히는 동안 내용은 커지는 버튼 너비까지 작아진다. 그 비율(버튼·알약 너비 / 화면 너비)을 CSS에 넘긴다(--button-scale, --pill-scale).
  // 폭이 바뀌는 동안(창 크기를 끌거나 옆 패널이 들어오고 나가는 동안)에는 재지 않고 멎은 뒤에 한 번 잰다.
  // 이 값은 묶음 전체가 물려받아, 프레임마다 고치면 그때마다 재생 패널 전체의 스타일을 다시 계산한다.
  useEffect(() => {
    const root = rootRef.current;
    const sheet = sheetRef.current;
    const mini = miniRef.current;
    if (!root || !sheet || !mini) return;
    const measure = () => {
      if (sheet.clientWidth === 0) return;
      const buttonWidth = parseFloat(getComputedStyle(root).getPropertyValue("--button-width"));
      root.style.setProperty("--button-scale", String(buttonWidth / sheet.clientWidth));
      root.style.setProperty("--pill-scale", String(mini.offsetWidth / sheet.clientWidth));
    };
    let timer = 0;
    const observer = new ResizeObserver(() => {
      window.clearTimeout(timer);
      timer = window.setTimeout(measure, SCALE_SETTLE_MS);
    });
    observer.observe(sheet);
    observer.observe(mini);
    measure();
    return () => {
      observer.disconnect();
      window.clearTimeout(timer);
    };
  }, []);

  const readDragMetrics = (): DragMetrics | null => {
    const root = rootRef.current;
    const mini = miniRef.current;
    if (!root || !mini) return null;
    const style = getComputedStyle(root);
    const read = (name: string) => parseFloat(style.getPropertyValue(name));
    return {
      sheetEnd: read("--sheet-end"),
      growStart: read("--grow-start"),
      growSpan: read("--grow-span"),
      buttonHeight: read("--button-height"),
      pillHeight: mini.offsetHeight,
      space: mini.getBoundingClientRect().bottom,
    };
  };

  /**
   * 패널 윗변이 화면 위에서 top만큼 내려오는 --fold. 윗변은 커지는 버튼의 윗변을 향해 내려오므로(NowPlayingSheet.module.css)
   * 식을 바로 풀 수 없어 반으로 나눠 찾는다. 이 구간에서 윗변은 --fold가 커질수록 늘 아래로 내려간다.
   * 접히는 구간 값(--sheet-end 등)과 버튼 높이는 끌기를 시작할 때 한 번만 읽어 매 프레임 강제 레이아웃을 피한다.
   */
  const foldForTop = (top: number, metrics: DragMetrics | null): number => {
    if (!metrics) return 0;
    const { sheetEnd, growStart, growSpan, buttonHeight, pillHeight, space } = metrics;
    const topAt = (fold: number) => {
      const grow = Math.min(1, Math.max(0, (fold - growStart) / growSpan));
      return Math.min(1, fold / sheetEnd) * (space - buttonHeight - grow * (pillHeight - buttonHeight));
    };
    if (top <= 0) return 0;
    if (top >= topAt(sheetEnd)) return sheetEnd;
    let low = 0;
    let high = sheetEnd;
    for (let step = 0; step < 20; step += 1) {
      const middle = (low + high) / 2;
      if (topAt(middle) < top) low = middle;
      else high = middle;
    }
    return (low + high) / 2;
  };

  /** 끄는 동안 줄어든 정도를 직접 정한다(null이면 펼침·접힘 상태의 값으로 돌아가며 움직인다). 매 움직임마다 React로 다시 그리지 않는다. */
  const setFold = (fold: number | null) => {
    for (const element of [sheetRef.current, fullRef.current, miniRef.current]) {
      if (fold === null) element?.style.removeProperty("--fold");
      else element?.style.setProperty("--fold", String(fold));
    }
  };

  /** 끌기를 끝낸다. 접을지는 놓은 위치와 빠르기로 정한다(cancel이면 접지 않는다). */
  const finishDrag = (drag: Drag, releaseTime: number, cancel: boolean) => {
    dragRef.current = null;
    if (!drag.engaged) return;
    suppressClickUntilRef.current = performance.now() + CLICK_AFTER_DRAG_MS;
    setDragging(false);
    setFold(null);
    if (cancel) return;
    const distance = drag.lastY - drag.startY;
    // 빠르게 당긴 뒤 멈췄다 놓으면 빠르기는 보지 않는다.
    const velocity = releaseTime - drag.lastTime > RELEASE_IDLE_MS ? 0 : drag.velocity;
    if (distance > COLLAPSE_DISTANCE_PX || velocity > COLLAPSE_VELOCITY_PX_PER_MS) onCollapse();
  };

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    // 놓은 것을 받지 못한 끌기(창 밖에서 놓음 등)가 남아 있으면 정리한다. 새로 눌렀으니 클릭 막기도 끝난다.
    if (dragRef.current) finishDrag(dragRef.current, event.timeStamp, true);
    suppressClickUntilRef.current = 0;
    if (!expanded || event.button !== 0 || !event.isPrimary) return;
    // 상단 제목 표시줄(<header> 또는 상위 56px)에서는 창 드래그(bridge.ts)와 경합하지 않도록 시트 끌기를 시작하지 않는다.
    if (event.clientY < TITLEBAR_HEIGHT_PX) return;
    if (event.target instanceof Element) {
      if (event.target.closest(NO_DRAG)) return;
      if (event.pointerType !== "mouse" && event.target.closest(TOUCH_SCROLL)) return;
    }
    if (event.clientY < TITLEBAR_HEIGHT_PX * 2) {
      const topbarRect = document.querySelector("header")?.getBoundingClientRect();
      if (topbarRect && topbarRect.height > 0 && event.clientY < topbarRect.bottom) return;
    }
    // 키가 낮은 창에서 내용을 내려 본 상태면 끌어내리기 대신 스크롤이다.
    if ((scrollRef.current?.scrollTop ?? 0) > 0) return;
    dragRef.current = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      lastY: event.clientY,
      lastTime: event.timeStamp,
      velocity: 0,
      engaged: false,
      metrics: null,
    };
  };

  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    // 버튼을 뗀 마우스(놓은 것을 받지 못한 경우)는 끌기가 아니다.
    if (event.pointerType === "mouse" && event.buttons === 0) {
      finishDrag(drag, event.timeStamp, true);
      return;
    }
    const dx = event.clientX - drag.startX;
    const dy = event.clientY - drag.startY;
    if (!drag.engaged) {
      // 옆으로 먼저 움직이면 끌기가 아니다.
      if (Math.abs(dx) > DRAG_SLOP_PX && Math.abs(dx) > Math.abs(dy)) {
        dragRef.current = null;
        return;
      }
      if (dy < DRAG_SLOP_PX) return;
      drag.engaged = true;
      drag.metrics = readDragMetrics();
      event.currentTarget.setPointerCapture(event.pointerId);
      window.getSelection()?.removeAllRanges();
      setDragging(true);
    }
    const elapsed = event.timeStamp - drag.lastTime;
    if (elapsed > 0) drag.velocity = (event.clientY - drag.lastY) / elapsed;
    drag.lastY = event.clientY;
    drag.lastTime = event.timeStamp;
    // 8px 임계값을 차감해 끌기가 시작되는 순간 시트가 갑자기 8px 점프하지 않게 패널 윗변이 손가락을 따라온다.
    setFold(foldForTop(Math.max(0, dy - DRAG_SLOP_PX), drag.metrics));
  };

  const onPointerEnd = (event: PointerEvent<HTMLDivElement>, cancel: boolean) => {
    const drag = dragRef.current;
    if (drag && drag.pointerId === event.pointerId) finishDrag(drag, event.timeStamp, cancel);
  };

  const rootStyle = useMemo<CSSProperties | undefined>(
    () => (colors ? ({ "--surface": colors.surface } as CSSProperties) : undefined),
    [colors],
  );

  return (
    <div
      ref={rootRef}
      className={styles.root}
      // 패널·미니 플레이어·그 안에서 여는 창의 바탕(--surface)은 늘 이 곡의 색이다. 페이지 쪽(<html>)의 값은 펼친 동안만,
      // 그것도 천천히 바뀌므로 그 값을 물려받으면 펼치는 사이 접기 버튼이 기본 색으로 비친다.
      // data-surface: 바탕에서 뽑는 색(스위치, 재생바, 초점 고리)도 이 바탕에서 다시 뽑는다(globals.css).
      style={rootStyle}
      data-surface=""
      data-expanded={expanded || undefined}
      data-dragging={dragging || undefined}
    >
      <div
        ref={sheetRef}
        className={styles.sheet}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={(event) => onPointerEnd(event, false)}
        onPointerCancel={(event) => onPointerEnd(event, true)}
        // 놓기 전에 포인터를 놓친 경우. 정상적으로 놓았으면 이미 끝난 뒤라 아무 일도 없다.
        onLostPointerCapture={(event) => onPointerEnd(event, true)}
        onClickCapture={(event) => {
          if (performance.now() >= suppressClickUntilRef.current) return;
          suppressClickUntilRef.current = 0;
          event.stopPropagation();
          event.preventDefault();
        }}
      >
        <div ref={fullRef} className={styles.full} inert={!expanded}>
          <div ref={scrollRef} className={styles.scroll}>
            {songPlayerMounted ? (
              <Suspense fallback={null}>
                <LazySongPlayer
                  song={song}
                  player={player}
                  clock={sheetClock}
                  colors={colors}
                  active={expanded}
                  drawerOpen={drawerOpen}
                  onCollapse={onCollapse}
                  onToggleDrawer={toggleDrawer}
                  onToggleQueue={toggleQueue}
                />
              </Suspense>
            ) : null}
          </div>
        </div>
      </div>
      <div
        ref={miniRef}
        className={styles.mini}
        onPointerEnter={preloadSongPlayer}
        onFocusCapture={preloadSongPlayer}
      >
        <MiniPlayer
          song={song}
          player={player}
          clock={miniClock}
          inert={expanded}
          onExpand={handleExpand}
          onToggleQueue={toggleQueue}
        />
      </div>
      <QueuePanel ref={queueRef} resetKey={`${expanded}:${docking}`} />
    </div>
  );
}
