import {
  lazy,
  memo,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
  type RefObject,
} from "react";
import {
  InfoIcon,
  NextIcon,
  PauseIcon,
  PlayIcon,
  PreviousIcon,
  QueueIcon,
  VolumeIcon,
  VolumeLowIcon,
  VolumeOffIcon,
} from "@/components/icons";
import button from "@/components/Button.module.css";
import { IconSwap, IconSwapGroup } from "@/components/IconSwap";
import { MarqueeText } from "@/components/MarqueeText";
import { formatTime } from "@/lib/lyrics";
import { useCoarsePointer } from "@/lib/motion";
import { useSidePanel } from "@/lib/settings";
import { useDockable } from "@/lib/sidePanels";
import type { LyricLine, Song } from "@/lib/song";
import { smallThumbnailUrl } from "@/lib/youtube";
import { useCurrentLyric } from "./useCurrentLyric";
import { useProgressBarAnimation, type Clock } from "./usePlaybackClock";
import { RepeatButton } from "./Transport";
import { useTrackSkip } from "./useTrackSkip";
import type { Player } from "./usePlayer";
import { useDialogMounted } from "./useSongWhileOpen";
import styles from "./MiniPlayer.module.css";

const SongInfoDialog = lazy(() => import("./SongInfoDialog").then((mod) => ({ default: mod.SongInfoDialog })));

type Props = {
  song: Song;
  player: Player;
  clock: Clock;
  inert: boolean;
  onExpand: () => void;
  /** 현재 재생목록 패널을 여닫는다. 누른 버튼을 넘긴다. */
  onToggleQueue: (button: HTMLButtonElement) => void;
};

/** 재생바가 알약 뒤로 내려가는 전환이 끝난 뒤 숨은 애니메이션·상태를 정리하기까지의 여유(ms) */
const SEEK_TUCK_MS = 450;
/** 볼륨 버튼과 볼륨바 사이를 대각선으로 오갈 때 모드가 끊기지 않게 주는 짧은 유예(ms) */
const VOL_LEAVE_GRACE_MS = 100;
/** 휠·키보드로 음량을 조절할 때 막대 위 % 표시를 유지하는 시간(ms) */
const VOL_WHEEL_TIP_MS = 700;
/** 마우스 휠·키보드 화살표 한 번에 바꾸는 음량(%) */
const VOL_STEP = 5;
/** 모핑된 볼륨바의 기본 폭(rem) */
const VOL_BAR_WIDTH_REM = 8.5;

const VOLUME_ICONS = {
  off: <VolumeOffIcon />,
  low: <VolumeLowIcon />,
  high: <VolumeIcon />,
};

function pointInside(element: HTMLElement | null, clientX: number, clientY: number): boolean {
  if (!element) return false;
  const rect = element.getBoundingClientRect();
  return clientX >= rect.left && clientX <= rect.right && clientY >= rect.top && clientY <= rect.bottom;
}

function areMiniPlayerPropsEqual(prev: Props, next: Props): boolean {
  return (
    prev.song === next.song &&
    prev.clock === next.clock &&
    prev.inert === next.inert &&
    prev.onExpand === next.onExpand &&
    prev.onToggleQueue === next.onToggleQueue &&
    prev.player.playing === next.player.playing &&
    prev.player.advancing === next.player.advancing &&
    prev.player.durationMs === next.player.durationMs &&
    prev.player.volume === next.player.volume &&
    prev.player.muted === next.player.muted &&
    prev.player.readMs === next.player.readMs &&
    prev.player.readSound === next.player.readSound &&
    prev.player.togglePlay === next.player.togglePlay &&
    prev.player.seek === next.player.seek &&
    prev.player.setVolume === next.player.setVolume &&
    prev.player.toggleMute === next.player.toggleMute
  );
}

/**
 * 접힌 재생 패널: 화면 아래 가운데에 떠 있는 알약. 어디를 눌러도(버튼 말고) 재생 화면이 펼쳐진다.
 * 좌우로 끌어 놓으면 곡을 넘긴다(왼쪽으로 다음 곡, 오른쪽으로 이전 곡). 좁은 화면에서는 이전 곡 버튼이 빠지므로 이것이 그 자리를 맡는다.
 * 알약 바탕은 왼쪽부터 재생한 만큼 밝게 차오르고, 마우스를 올리면 알약 위로 재생바가 튀어나와 그것으로 재생 위치를 옮긴다(Progress).
 * 음량 버튼에 마우스를 올리면(키보드 초점 포함) 위의 재생바가 음량 버튼 중심으로 부드럽게 줄어들며 볼륨바로 변신하고,
 * 음량 버튼을 클릭하면 즉시 음소거를 전환한다.
 * 앨범아트를 누르면 재생 화면을 펼치지 않고 곡 정보 창을 연다.
 * 버튼은 음량 · 이전 곡 · 재생/일시정지 · 다음 곡 · 반복 · 현재 재생목록 순서다. 반복은 재생 화면에서처럼 다음 곡 오른쪽이고,
 * 무엇이 이어 나올지를 정하는 것이라 현재 재생목록 옆이다.
 * 이전·다음 곡 버튼은 갈 곳이 없어도(현재 재생목록에 한 곡뿐) 꺼진 채로 자리를 지킨다. 곡 수에 따라 버튼 줄이 달라지지 않는다.
 */
export const MiniPlayer = memo(function MiniPlayer({ song, player, clock, inert, onExpand, onToggleQueue }: Props) {
  const queueOpen = useSidePanel("queue");
  // 창이 넓으면 현재 재생목록은 창 옆에 고정하는 패널이고, 버튼은 그 패널을 넣었다 뺀다(켜진 토글). 좁으면 버튼에서 펼쳐진다.
  const dockable = useDockable();
  const { playing, togglePlay, volume, muted, readSound, setVolume, toggleMute } = player;
  const track = useTrackSkip(player);
  const alone = track.count < 2;
  const rootRef = useRef<HTMLDivElement>(null);
  const progressRef = useRef<HTMLDivElement>(null);
  const controlsRef = useRef<HTMLSpanElement>(null);
  const volumeWrapRef = useRef<HTMLSpanElement>(null);
  const volumeBtnRef = useRef<HTMLButtonElement>(null);
  const volHitRef = useRef<HTMLDivElement>(null);
  const swipe = useSwipe(rootRef, track.hasPrevious, track.hasNext, track.skip);
  const [infoOpen, setInfoOpen] = useState(false);
  const infoMounted = useDialogMounted(infoOpen);
  const [hovered, setHovered] = useState(false);
  const [hoverTail, setHoverTail] = useState(false);
  const [volHover, setVolHover] = useState(false);
  const [volTail, setVolTail] = useState(false);
  const [volTouchOpen, setVolTouchOpen] = useState(false);
  const [volBtnFocused, setVolBtnFocused] = useState(false);
  const [volInputFocused, setVolInputFocused] = useState(false);
  const [volScrubbing, setVolScrubbing] = useState(false);
  const [seekScrubbing, setSeekScrubbing] = useState(false);
  const [wheelTip, setWheelTip] = useState(false);
  const [volBtnVisible, setVolBtnVisible] = useState(true);
  const coarsePointer = useCoarsePointer();
  const miniHoveredRef = useRef(false);
  const inVolBtnRef = useRef(false);
  const inVolBarRef = useRef(false);
  const volScrubbingRef = useRef(false);
  const lastVolPointerTypeRef = useRef("");
  const hoverTailRef = useRef<number | undefined>(undefined);
  const volLeaveTimerRef = useRef<number | undefined>(undefined);
  const volTailTimerRef = useRef<number | undefined>(undefined);
  const wheelTipTimerRef = useRef<number | undefined>(undefined);
  const coverRef = useRef<HTMLButtonElement>(null);

  useEffect(
    () => () => {
      window.clearTimeout(hoverTailRef.current);
      window.clearTimeout(volLeaveTimerRef.current);
      window.clearTimeout(volTailTimerRef.current);
      window.clearTimeout(wheelTipTimerRef.current);
    },
    [],
  );

  // 볼륨 버튼의 가로 중심을 미니 플레이어 기준으로 재어 --vol-left·--vol-right에 반영한다.
  // rAF 병합과 변경 가드로 창 크기 변화·옆 패널 슬라이드 중 불필요한 레이아웃 재계산과 스타일 쓰기를 막는다.
  useLayoutEffect(() => {
    const mini = rootRef.current;
    const progress = progressRef.current;
    const btn = volumeBtnRef.current;
    const controls = controlsRef.current;
    if (!mini || !progress || !btn) return;

    let rafId = 0;
    let lastVisible: boolean | null = null;
    let lastLeft = "";
    let lastRight = "";
    let rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;

    const measure = () => {
      const miniRect = mini.getBoundingClientRect();
      const btnRect = btn.getBoundingClientRect();
      const visible = miniRect.width > 0 && btnRect.width > 0;
      if (visible !== lastVisible) {
        lastVisible = visible;
        setVolBtnVisible(visible);
      }
      if (!visible) return;
      const side = miniRect.height / 2;
      const width = Math.min(VOL_BAR_WIDTH_REM * rem, Math.max(0, miniRect.width - 2 * side));
      const center = btnRect.left + btnRect.width / 2 - miniRect.left;
      const minLeft = side;
      const maxLeft = Math.max(minLeft, miniRect.width - side - width);
      const left = Math.min(maxLeft, Math.max(minLeft, center - width / 2));
      const right = Math.max(side, miniRect.width - (left + width));

      const nextLeft = `${left.toFixed(2)}px`;
      const nextRight = `${right.toFixed(2)}px`;

      if (nextLeft !== lastLeft) {
        lastLeft = nextLeft;
        progress.style.setProperty("--vol-left", nextLeft);
      }
      if (nextRight !== lastRight) {
        lastRight = nextRight;
        progress.style.setProperty("--vol-right", nextRight);
      }
    };

    const scheduleMeasure = () => {
      if (rafId !== 0) return;
      rafId = window.requestAnimationFrame(() => {
        rafId = 0;
        rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
        measure();
      });
    };

    measure();
    const observer = new ResizeObserver(scheduleMeasure);
    observer.observe(mini);
    if (controls) observer.observe(controls);
    return () => {
      observer.disconnect();
      if (rafId !== 0) window.cancelAnimationFrame(rafId);
    };
  }, []);

  const flashWheelTip = useCallback(() => {
    window.clearTimeout(wheelTipTimerRef.current);
    setWheelTip(true);
    wheelTipTimerRef.current = window.setTimeout(() => setWheelTip(false), VOL_WHEEL_TIP_MS);
  }, []);

  const stepVolume = useCallback(
    (delta: number) => {
      const { volume: current, muted: isMuted } = readSound();
      const base = isMuted ? 0 : current;
      const next = Math.min(100, Math.max(0, base + delta));
      if (next !== base || (isMuted && next > 0)) setVolume(next);
      flashWheelTip();
    },
    [readSound, setVolume, flashWheelTip],
  );

  // 볼륨 버튼 또는 모핑된 볼륨바 위에서 마우스 휠을 굴리면 페이지 스크롤을 막고 음량을 ±5%씩 조절한다.
  // React의 onWheel은 passive 리스너라 preventDefault가 듣지 않으므로 네이티브 non-passive 리스너로 직접 건다.
  useEffect(() => {
    const targets = [volumeWrapRef.current, volHitRef.current].filter((el): el is HTMLElement => el !== null);
    if (targets.length === 0) return;
    const onWheel = (event: WheelEvent) => {
      if (event.deltaY === 0) return;
      event.preventDefault();
      event.stopPropagation();
      stepVolume(event.deltaY < 0 ? VOL_STEP : -VOL_STEP);
    };
    for (const target of targets) target.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      for (const target of targets) target.removeEventListener("wheel", onWheel);
    };
  }, [stepVolume]);

  const enterVolZone = useCallback((part: "btn" | "bar") => {
    if (part === "btn") inVolBtnRef.current = true;
    else inVolBarRef.current = true;
    window.clearTimeout(volLeaveTimerRef.current);
    window.clearTimeout(volTailTimerRef.current);
    setVolHover(true);
    setVolTail(true);
  }, []);

  const leaveVolZone = useCallback((part: "btn" | "bar") => {
    if (part === "btn") inVolBtnRef.current = false;
    else inVolBarRef.current = false;
    if (inVolBtnRef.current || inVolBarRef.current) return;
    window.clearTimeout(volLeaveTimerRef.current);
    volLeaveTimerRef.current = window.setTimeout(() => {
      if (inVolBtnRef.current || inVolBarRef.current) return;
      setVolHover(false);
      // 미니 플레이어 안에서 다른 곳으로 옮겼으면 바로 재생바로 넓어지고,
      // 미니 플레이어 밖으로 나갔으면 알약 뒤로 내려가는 동안 좁은 볼륨바 모양을 유지한다.
      if (miniHoveredRef.current) {
        setVolTail(false);
      } else {
        window.clearTimeout(volTailTimerRef.current);
        volTailTimerRef.current = window.setTimeout(() => {
          if (!inVolBtnRef.current && !inVolBarRef.current) setVolTail(false);
        }, SEEK_TUCK_MS);
      }
    }, VOL_LEAVE_GRACE_MS);
  }, []);

  const handleVolBarEnter = useCallback(() => enterVolZone("bar"), [enterVolZone]);
  const handleVolBarLeave = useCallback(() => leaveVolZone("bar"), [leaveVolZone]);
  const handleVolInputFocus = useCallback(() => setVolInputFocused(true), []);
  const handleVolInputBlur = useCallback(() => setVolInputFocused(false), []);
  const handleCloseInfo = useCallback(() => {
    setInfoOpen(false);
    coverRef.current?.focus();
  }, []);

  const handleVolScrubStart = useCallback(() => {
    window.clearTimeout(volLeaveTimerRef.current);
    volScrubbingRef.current = true;
    setVolScrubbing(true);
  }, []);

  const handleVolScrubEnd = useCallback(
    (clientX: number, clientY: number, pointerType: string): boolean => {
      if (!volScrubbingRef.current) return false;
      volScrubbingRef.current = false;
      setVolScrubbing(false);
      if (pointerType === "touch") {
        inVolBtnRef.current = false;
        inVolBarRef.current = false;
        return true;
      }
      const onBtn = pointInside(volumeWrapRef.current, clientX, clientY);
      const onBar = pointInside(volHitRef.current, clientX, clientY);
      inVolBtnRef.current = onBtn;
      inVolBarRef.current = onBar;
      if (!onBtn && !onBar) leaveVolZone("bar");
      return true;
    },
    [leaveVolZone],
  );

  useEffect(() => {
    if (!volTouchOpen) return;
    const onOutsidePointerDown = (event: globalThis.PointerEvent) => {
      const target = event.target as Node | null;
      if (volumeWrapRef.current?.contains(target) || volHitRef.current?.contains(target)) return;
      setVolTouchOpen(false);
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") setVolTouchOpen(false);
    };
    window.addEventListener("pointerdown", onOutsidePointerDown, true);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onOutsidePointerDown, true);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [volTouchOpen]);

  const onVolumeButtonKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (event.key === "ArrowRight" || event.key === "ArrowUp") {
      event.preventDefault();
      stepVolume(VOL_STEP);
    } else if (event.key === "ArrowLeft" || event.key === "ArrowDown") {
      event.preventDefault();
      stepVolume(-VOL_STEP);
    } else if (event.key === "Home") {
      event.preventDefault();
      setVolume(0);
      flashWheelTip();
    } else if (event.key === "End") {
      event.preventDefault();
      setVolume(100);
      flashWheelTip();
    }
  };

  const canVolume = !inert && volBtnVisible && !seekScrubbing;
  const activeVolTouch = volTouchOpen && canVolume && swipe.armed === null;
  const volumeEngaged = canVolume && (volHover || volScrubbing || volBtnFocused || volInputFocused || wheelTip || activeVolTouch);
  const volumeMode = canVolume && (volumeEngaged || (!hovered && hoverTail && volTail));
  const volumeLift = canVolume && (volScrubbing || volBtnFocused || volInputFocused || wheelTip || activeVolTouch);

  return (
    <>
      <div
        ref={rootRef}
        className={styles.mini}
        data-swipe={swipe.armed ?? undefined}
        data-volume-mode={volumeMode || undefined}
        inert={inert}
        onPointerEnter={(event) => {
          if (event.pointerType === "touch") return;
          miniHoveredRef.current = true;
          window.clearTimeout(hoverTailRef.current);
          window.clearTimeout(volTailTimerRef.current);
          setHovered(true);
          setHoverTail(true);
          if (!inVolBtnRef.current && !inVolBarRef.current) {
            setVolHover(false);
            setVolTail(false);
          }
        }}
        onPointerLeave={(event) => {
          if (event.pointerType === "touch") return;
          miniHoveredRef.current = false;
          setHovered(false);
          window.clearTimeout(hoverTailRef.current);
          hoverTailRef.current = window.setTimeout(() => {
            setHoverTail(false);
            if (!inVolBtnRef.current && !inVolBarRef.current) setVolTail(false);
          }, SEEK_TUCK_MS);
        }}
      >
        <Progress
          progressRef={progressRef}
          volHitRef={volHitRef}
          player={player}
          clock={clock}
          inert={inert}
          hovered={hovered}
          hoverTail={hoverTail}
          coarsePointer={coarsePointer}
          volumeMode={volumeMode}
          volumeLift={volumeLift}
          volScrubbing={volScrubbing}
          wheelTip={wheelTip}
          onSeekScrubbingChange={setSeekScrubbing}
          onVolBarEnter={handleVolBarEnter}
          onVolBarLeave={handleVolBarLeave}
          onVolScrubStart={handleVolScrubStart}
          onVolScrubEnd={handleVolScrubEnd}
          onVolInputFocus={handleVolInputFocus}
          onVolInputBlur={handleVolInputBlur}
          onVolKeyStep={stepVolume}
        />
        <button
          type="button"
          className={styles.expand}
          aria-label={`재생 화면 열기: ${song.title}`}
          {...swipe.handlers}
          onClick={(event) => {
            if (swipe.consumeClick()) event.preventDefault();
            else onExpand();
          }}
        />
        <button
          ref={coverRef}
          type="button"
          className={styles.cover}
          aria-label="곡 정보"
          aria-haspopup="dialog"
          data-tooltip=""
          onClick={() => setInfoOpen(true)}
        >
          <img className={styles.thumb} src={smallThumbnailUrl(song.videoId)} width={48} height={48} decoding="async" alt="" />
          <span className={styles.coverInfo} aria-hidden="true">
            <InfoIcon />
          </span>
        </button>
        <NowLine
          title={song.title}
          artist={song.artist}
          lines={song.lyricsSynced ? song.lines : NO_LINES}
          clock={clock}
        />
        <span ref={controlsRef} className={styles.controls}>
          {/* 마우스 호버 시 볼륨바로 모핑되고 클릭 시 음소거, 터치에서는 첫 탭으로 볼륨바를 열고 열린 상태에서 다시 탭하면 음소거한다. */}
          <span
            ref={volumeWrapRef}
            className={styles.volumeWrap}
            onPointerEnter={(event) => {
              if (event.pointerType === "touch") return;
              enterVolZone("btn");
            }}
            onPointerLeave={(event) => {
              if (event.pointerType === "touch") return;
              leaveVolZone("btn");
            }}
          >
            <button
              ref={volumeBtnRef}
              type="button"
              className={`${button.icon} ${button.muted} ${styles.button} ${styles.volumeButton}`}
              aria-label={muted ? "음소거 해제" : "음소거"}
              aria-pressed={muted}
              onPointerDown={(event) => {
                lastVolPointerTypeRef.current = event.pointerType;
              }}
              onClick={() => {
                const isTouch = lastVolPointerTypeRef.current === "touch";
                lastVolPointerTypeRef.current = "";
                if (isTouch && !activeVolTouch) {
                  setVolTouchOpen(true);
                  flashWheelTip();
                  return;
                }
                toggleMute();
                if (isTouch) flashWheelTip();
              }}
              onFocus={(event) => {
                if (event.currentTarget.matches(":focus-visible")) setVolBtnFocused(true);
              }}
              onBlur={() => setVolBtnFocused(false)}
              onKeyDown={onVolumeButtonKeyDown}
            >
              <IconSwapGroup
                current={muted || volume === 0 ? "off" : volume < 50 ? "low" : "high"}
                items={VOLUME_ICONS}
              />
            </button>
          </span>
          <button
            type="button"
            className={`${button.icon} ${styles.button} ${styles.previous}`}
            aria-label="이전 곡"
            data-tooltip=""
            data-shortcut="Shift+P"
            aria-disabled={alone || undefined}
            onClick={() => {
              if (!alone) track.previous();
            }}
          >
            <PreviousIcon />
          </button>
          <button
            type="button"
            className={`${button.icon} ${styles.button} ${styles.play}`}
            aria-label={playing ? "일시정지" : "재생"}
            data-tooltip=""
            data-shortcut="Space"
            onClick={togglePlay}
          >
            <IconSwap active={playing} on={<PauseIcon />} off={<PlayIcon />} />
          </button>
          <button
            type="button"
            className={`${button.icon} ${styles.button} ${styles.next}`}
            aria-label="다음 곡"
            data-tooltip=""
            data-shortcut="Shift+N"
            aria-disabled={!track.hasNext || undefined}
            onClick={() => {
              if (track.hasNext) track.next();
            }}
          >
            <NextIcon />
          </button>
          <RepeatButton className={`${button.icon} ${styles.button} ${styles.repeat}`} />
          <button
            type="button"
            className={`${button.icon} ${button.muted} ${styles.button} ${styles.queue}`}
            aria-label="현재 재생목록"
            aria-haspopup={dockable ? undefined : "dialog"}
            aria-pressed={dockable ? queueOpen : undefined}
            data-tooltip=""
            data-shortcut="Q"
            data-queue-button=""
            onClick={(event) => onToggleQueue(event.currentTarget)}
          >
            <QueueIcon />
          </button>
        </span>
      </div>
      {/* 알약 안에 두면 알약 칸의 클릭 통과·쌓임 규칙을 받으므로 옆에 둔다. */}
      {infoMounted ? (
        <Suspense fallback={null}>
          <SongInfoDialog song={song} open={infoOpen} onClose={handleCloseInfo} />
        </Suspense>
      ) : null}
    </>
  );
}, areMiniPlayerPropsEqual);

/** 재생에 맞출 줄이 없는 곡(시각 없는 가사)에 넘기는 빈 목록 */
const NO_LINES: readonly LyricLine[] = [];

/**
 * 제목 자리. 가사를 부르는 동안은 지금 가사 한 줄이 제목 자리를 차지하고, 제목·아티스트는 그 아래 한 줄로 작게 내려간다.
 * 첫 줄 전, 간주 중, 가사가 없거나 시각 없는 가사일 때는 제목과 아티스트를 보인다. 줄이 바뀔 때만 다시 그린다.
 * 자리보다 긴 제목은 흐른다. 가사 줄은 금방 바뀌므로 말줄임으로 둔다.
 */
const NowLine = memo(function NowLine({
  title,
  artist,
  lines,
  clock,
}: {
  title: string;
  artist: string;
  lines: readonly LyricLine[];
  clock: Clock;
}) {
  const lyric = useCurrentLyric(lines, clock);

  if (lyric === null) {
    return (
      <span className={styles.text}>
        <span key="title" className={styles.primary}>
          <MarqueeText text={title} singleLine />
        </span>
        <span className={styles.secondary}>{artist}</span>
      </span>
    );
  }
  return (
    <span className={styles.text}>
      {/* 줄이 바뀔 때마다 새로 그려 떠오르며 나타난다. */}
      <span key={lyric.index} className={`${styles.primary} ${styles.lyric}`}>
        {lyric.text}
      </span>
      <span className={styles.secondary}>
        <MarqueeText text={`${title} · ${artist}`} singleLine />
      </span>
    </span>
  );
});

export { useCurrentLyric } from "./useCurrentLyric";

type Swipe = {
  pointerId: number;
  startX: number;
  startY: number;
  engaged: boolean;
  /** 누른 곳에서 좌우로 움직인 거리(px). 왼쪽이 음수다. */
  dx: number;
};

/** 좌우로 이만큼 움직여야 끌기로 본다. 그 전에는 펼치기 클릭이다. */
const SWIPE_SLOP_PX = 6;
/** 이만큼 넘게 끌고 놓으면 곡을 넘긴다. */
const SWIPE_COMMIT_PX = 56;
/** 알약이 손가락을 따라 밀리는 비율과 한계(px). 그쪽으로 넘길 곡이 없으면 훨씬 뻑뻑하게 밀린다. */
const SWIPE_FOLLOW = 0.4;
const SWIPE_STIFF = 0.1;
const SWIPE_MAX_PX = 44;
/** 끌기를 마친 뒤 이 시간 안에 오는 클릭은 끌기에 딸린 것으로 보고 무시한다. */
const CLICK_AFTER_DRAG_MS = 400;

/**
 * 알약을 좌우로 끌어 곡을 넘긴다. 왼쪽으로 끌어 놓으면 다음 곡, 오른쪽이면 이전 곡이다(버튼과 달리 되감지 않고 바로 앞 곡으로 간다).
 * 끄는 동안 알약이 손가락을 조금 따라오고(--swipe), 놓으면 넘어갈 만큼 끌었을 때 그쪽 버튼이 밝아진다(armed). 놓으면 제자리로 튕겨 돌아온다.
 */
function useSwipe(
  rootRef: RefObject<HTMLDivElement | null>,
  canPrevious: boolean,
  canNext: boolean,
  skip: (step: 1 | -1) => void,
) {
  const swipeRef = useRef<Swipe | null>(null);
  /** 끌기를 마친 뒤 이 시각까지 따라오는 클릭(펼치기)을 한 번 무시한다. 터치는 놓은 뒤 클릭이 조금 늦게 올 수 있다. */
  const suppressClickUntilRef = useRef(0);
  /** 끄는 중이면 지금 놓았을 때 일어날 일. 끌지 않으면 null이다. */
  const [armed, setArmed] = useState<"previous" | "next" | "none" | null>(null);

  const stepOf = (dx: number) => (dx <= -SWIPE_COMMIT_PX && canNext ? 1 : dx >= SWIPE_COMMIT_PX && canPrevious ? -1 : 0);

  const end = (commit: boolean) => {
    const swipe = swipeRef.current;
    swipeRef.current = null;
    if (!swipe?.engaged) return;
    setArmed(null);
    rootRef.current?.style.removeProperty("--swipe");
    suppressClickUntilRef.current = performance.now() + CLICK_AFTER_DRAG_MS;
    const step = commit ? stepOf(swipe.dx) : 0;
    if (step !== 0) skip(step);
  };

  const handlers = {
    onPointerDown: (event: PointerEvent<HTMLButtonElement>) => {
      // 새로 누르면 앞선 끌기의 클릭 막기는 끝난다.
      suppressClickUntilRef.current = 0;
      if (event.button !== 0 || !event.isPrimary) return;
      swipeRef.current = { pointerId: event.pointerId, startX: event.clientX, startY: event.clientY, engaged: false, dx: 0 };
    },
    onPointerMove: (event: PointerEvent<HTMLButtonElement>) => {
      const swipe = swipeRef.current;
      if (!swipe || swipe.pointerId !== event.pointerId) return;
      // 버튼을 뗀 마우스(창 밖에서 놓아 놓친 경우)는 끌기가 아니다.
      if (event.pointerType === "mouse" && event.buttons === 0) {
        end(false);
        return;
      }
      const dx = event.clientX - swipe.startX;
      if (!swipe.engaged) {
        const dy = Math.abs(event.clientY - swipe.startY);
        // 위아래로 먼저 움직이면 끌기가 아니다(터치에서는 페이지 스크롤).
        if (dy > SWIPE_SLOP_PX && dy > Math.abs(dx)) {
          swipeRef.current = null;
          return;
        }
        if (Math.abs(dx) < SWIPE_SLOP_PX) return;
        swipe.engaged = true;
        event.currentTarget.setPointerCapture(event.pointerId);
      }
      swipe.dx = dx;
      const follow = (dx < 0 ? canNext : canPrevious) ? SWIPE_FOLLOW : SWIPE_STIFF;
      const shift = Math.sign(dx) * Math.min(SWIPE_MAX_PX, Math.abs(dx) * follow);
      rootRef.current?.style.setProperty("--swipe", `${shift.toFixed(2)}px`);
      const step = stepOf(dx);
      setArmed(step === 1 ? "next" : step === -1 ? "previous" : "none");
    },
    onPointerUp: (event: PointerEvent<HTMLButtonElement>) => {
      if (swipeRef.current?.pointerId === event.pointerId) end(true);
    },
    onPointerCancel: (event: PointerEvent<HTMLButtonElement>) => {
      if (swipeRef.current?.pointerId === event.pointerId) end(false);
    },
    // 놓기 전에 포인터를 놓친 경우. 정상적으로 놓았으면 이미 끝난 뒤라 아무 일도 없다.
    onLostPointerCapture: (event: PointerEvent<HTMLButtonElement>) => {
      if (swipeRef.current?.pointerId === event.pointerId) end(false);
    },
  };

  const consumeClick = () => {
    if (performance.now() >= suppressClickUntilRef.current) return false;
    suppressClickUntilRef.current = 0;
    return true;
  };

  return { armed, handlers, consumeClick };
}

/** 재생바에 키보드 초점이 있을 때 화살표 한 번에 옮기는 시간 */
const SEEK_STEP_MS = 5000;

type ProgressProps = {
  progressRef: RefObject<HTMLDivElement | null>;
  volHitRef: RefObject<HTMLDivElement | null>;
  player: Player;
  clock: Clock;
  inert: boolean;
  hovered: boolean;
  hoverTail: boolean;
  coarsePointer: boolean;
  volumeMode: boolean;
  volumeLift: boolean;
  volScrubbing: boolean;
  wheelTip: boolean;
  onSeekScrubbingChange: (scrubbing: boolean) => void;
  onVolBarEnter: () => void;
  onVolBarLeave: () => void;
  onVolScrubStart: () => void;
  onVolScrubEnd: (clientX: number, clientY: number, pointerType: string) => boolean;
  onVolInputFocus: () => void;
  onVolInputBlur: () => void;
  onVolKeyStep: (delta: number) => void;
};

function areProgressPropsEqual(prev: ProgressProps, next: ProgressProps): boolean {
  return (
    prev.progressRef === next.progressRef &&
    prev.volHitRef === next.volHitRef &&
    prev.clock === next.clock &&
    prev.inert === next.inert &&
    prev.hovered === next.hovered &&
    prev.hoverTail === next.hoverTail &&
    prev.coarsePointer === next.coarsePointer &&
    prev.volumeMode === next.volumeMode &&
    prev.volumeLift === next.volumeLift &&
    prev.volScrubbing === next.volScrubbing &&
    prev.wheelTip === next.wheelTip &&
    prev.onSeekScrubbingChange === next.onSeekScrubbingChange &&
    prev.onVolBarEnter === next.onVolBarEnter &&
    prev.onVolBarLeave === next.onVolBarLeave &&
    prev.onVolScrubStart === next.onVolScrubStart &&
    prev.onVolScrubEnd === next.onVolScrubEnd &&
    prev.onVolInputFocus === next.onVolInputFocus &&
    prev.onVolInputBlur === next.onVolInputBlur &&
    prev.onVolKeyStep === next.onVolKeyStep &&
    prev.player.advancing === next.player.advancing &&
    prev.player.durationMs === next.player.durationMs &&
    prev.player.seek === next.player.seek &&
    prev.player.readMs === next.player.readMs &&
    prev.player.volume === next.player.volume &&
    prev.player.muted === next.player.muted &&
    prev.player.setVolume === next.player.setVolume
  );
}

/**
 * 진행 표시와 모핑 재생바/볼륨바.
 * - 평소에는 알약 바탕이 왼쪽부터 재생한 만큼 밝게 차오른다.
 * - 알약에 마우스를 올리면 알약 위로 같은 색의 재생바가 튀어나오고(순수 GPU WAAPI scaleX, 0Hz JS),
 *   음량 버튼 위에 마우스를 올리면 그 재생바가 그대로 음량 버튼 중심으로 줄어들며 볼륨바로 변신한다.
 * - 재생 위치와 볼륨은 각각 독립된 range 입력으로 마우스 클릭·드래그·키보드 조작을 받는다.
 * - 1Hz `aria-valuetext`와 120Hz+ 호버 말풍선 좌표/글자는 DOM ref로 직접 갱신해 재생·호버 중 React 재렌더를 0Hz로 유지한다.
 */
const Progress = memo(function Progress({
  progressRef,
  volHitRef,
  player,
  clock,
  inert,
  hovered,
  hoverTail,
  coarsePointer,
  volumeMode,
  volumeLift,
  volScrubbing,
  wheelTip,
  onSeekScrubbingChange,
  onVolBarEnter,
  onVolBarLeave,
  onVolScrubStart,
  onVolScrubEnd,
  onVolInputFocus,
  onVolInputBlur,
  onVolKeyStep,
}: ProgressProps) {
  const { advancing, durationMs, seek, readMs, volume, muted, setVolume } = player;
  const fillBarRef = useRef<HTMLSpanElement>(null);
  const seekFillRef = useRef<HTMLSpanElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const seekTipRef = useRef<HTMLSpanElement>(null);
  const volTipRef = useRef<HTMLSpanElement>(null);
  /** 막대를 끄는 중인 위치(ms)와 활성 포인터 ID. 끌지 않으면 null이다. */
  const scrubRef = useRef<number | null>(null);
  const scrubPointerIdRef = useRef<number | null>(null);
  const [scrubbing, setScrubbing] = useState(false);
  const [seekFocused, setSeekFocused] = useState(false);
  /** 숨은 재생바(.seekFill)가 내려가는 동안 애니메이션을 이어 주기 위한 유지 플래그 */
  const [seekTail, setSeekTail] = useState(false);
  const tailTimerRef = useRef<number | undefined>(undefined);
  /** 포인터가 재생바 위에 있는지. 비율 자체는 ref로 직접 써 pointermove마다 재렌더하지 않는다. */
  const [seekAiming, setSeekAiming] = useState(false);
  const seekAimRatioRef = useRef(0);
  /** 포인터가 볼륨바 위에 있는지. 비율 자체는 ref로 직접 써 pointermove마다 재렌더하지 않는다. */
  const [volAiming, setVolAiming] = useState(false);
  const volAimRatioRef = useRef(0);
  const [wasVolumeMode, setWasVolumeMode] = useState(volumeMode);
  if (volumeMode !== wasVolumeMode) {
    setWasVolumeMode(volumeMode);
    if (!volumeMode && volAiming) setVolAiming(false);
  }
  const shownSecRef = useRef(-1);

  const wantSeek = !inert && (hovered || scrubbing || seekFocused || coarsePointer);
  const seekActive = !inert && (wantSeek || hoverTail || seekTail) && !volumeMode;
  const lifted = !inert && (scrubbing || volScrubbing || volumeLift || seekFocused);

  useEffect(() => {
    window.clearTimeout(tailTimerRef.current);
    if (wantSeek) return;
    tailTimerRef.current = window.setTimeout(() => setSeekTail(false), SEEK_TUCK_MS);
    return () => window.clearTimeout(tailTimerRef.current);
  }, [wantSeek]);

  const markSeekTouched = useCallback(() => {
    window.clearTimeout(tailTimerRef.current);
    setSeekTail(true);
  }, []);

  // 알약 바탕 채움은 순수 GPU 합성기 WAAPI(scaleX, 120fps·144fps+, JS 0Hz)로 흐른다.
  useProgressBarAnimation(fillBarRef, clock, { active: !inert && advancing, durationMs, scrubbing });
  // 알약 위로 솟는 재생바(.seekFill)는 실제로 재생바 모드로 보일 때만 GPU 애니메이션을 켠다.
  useProgressBarAnimation(seekFillRef, clock, { active: seekActive && advancing, durationMs, scrubbing });

  const writeValueText = useCallback((sec: number, durMs: number) => {
    inputRef.current?.setAttribute("aria-valuetext", `${formatTime(sec * 1000)} / ${formatTime(durMs)}`);
  }, []);

  useLayoutEffect(() => {
    const ms = scrubRef.current ?? clock.readMs();
    if (inputRef.current) inputRef.current.value = String(Math.round(ms));
    const sec = Math.floor(ms / 1000);
    shownSecRef.current = sec;
    writeValueText(sec, durationMs);
  }, [clock, durationMs, writeValueText]);

  const paintScrub = useCallback(
    (ms: number) => {
      const ratio = durationMs > 0 ? Math.min(1, Math.max(0, ms / durationMs)) : 0;
      const transform = `scaleX(${ratio})`;
      if (fillBarRef.current) fillBarRef.current.style.transform = transform;
      if (seekFillRef.current) seekFillRef.current.style.transform = transform;
      if (inputRef.current) inputRef.current.value = String(Math.round(ms));
      const sec = Math.floor(ms / 1000);
      if (sec !== shownSecRef.current) {
        shownSecRef.current = sec;
        writeValueText(sec, durationMs);
      }
    },
    [durationMs, writeValueText],
  );

  // 접근성 시각(aria-valuetext)과 range 입력은 정수 초 경계(1Hz)와 탐색·복귀 시에만 DOM을 직접 갱신한다.
  useEffect(
    () =>
      clock.subscribeSecond((ms) => {
        if (scrubRef.current !== null) return;
        if (inputRef.current) inputRef.current.value = String(Math.round(ms));
        const sec = Math.floor(ms / 1000);
        if (sec !== shownSecRef.current) {
          shownSecRef.current = sec;
          writeValueText(sec, durationMs);
        }
      }),
    [clock, durationMs, writeValueText],
  );

  const paintSeekTip = useCallback((ratio: number, durMs: number) => {
    const el = seekTipRef.current;
    if (!el) return;
    el.style.setProperty("--aim", String(ratio));
    const text = `${formatTime(ratio * durMs)} / ${formatTime(durMs)}`;
    if (el.textContent !== text) el.textContent = text;
  }, []);

  const showSeekTip = !volumeMode && seekAiming;
  useLayoutEffect(() => {
    if (showSeekTip) paintSeekTip(seekAimRatioRef.current, durationMs);
  }, [showSeekTip, durationMs, paintSeekTip]);

  const aimAt = (event: PointerEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const ratio = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
    seekAimRatioRef.current = ratio;
    paintSeekTip(ratio, durationMs);
    setSeekAiming(true);
  };

  const shownVolume = muted ? 0 : volume;
  const volRatio = Math.min(1, Math.max(0, shownVolume / 100));
  const savedVolRatio = Math.min(1, Math.max(0, volume / 100));
  const showVolTip = volumeMode && (volScrubbing || volAiming || wheelTip);

  const paintVolTip = useCallback((ratio: number, text: string) => {
    const el = volTipRef.current;
    if (!el) return;
    el.style.setProperty("--aim", String(ratio));
    if (el.textContent !== text) el.textContent = text;
  }, []);

  useLayoutEffect(() => {
    if (!showVolTip) return;
    const ratio = volScrubbing || wheelTip ? volRatio : volAimRatioRef.current;
    const text =
      volScrubbing || wheelTip
        ? muted
          ? "음소거"
          : `${shownVolume}%`
        : `${Math.round(volAimRatioRef.current * 100)}%`;
    paintVolTip(ratio, text);
  }, [showVolTip, volScrubbing, wheelTip, volRatio, muted, shownVolume, paintVolTip]);

  const volAimAt = (event: PointerEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const ratio = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
    volAimRatioRef.current = ratio;
    if (!volScrubbing && !wheelTip) paintVolTip(ratio, `${Math.round(ratio * 100)}%`);
    setVolAiming(true);
  };

  const endVolScrub = (event: PointerEvent<HTMLElement>) => {
    if (!onVolScrubEnd(event.clientX, event.clientY, event.pointerType)) return;
    if (event.pointerType === "touch" || !pointInside(volHitRef.current, event.clientX, event.clientY)) {
      setVolAiming(false);
    }
  };

  const commitScrub = (event: PointerEvent<HTMLInputElement>) => {
    if (scrubPointerIdRef.current !== null && event.pointerId !== scrubPointerIdRef.current) return;
    const target = scrubRef.current;
    if (target === null) return;
    scrubRef.current = null;
    scrubPointerIdRef.current = null;
    setScrubbing(false);
    onSeekScrubbingChange(false);
    if (event.pointerType === "touch") setSeekAiming(false);
    seek(target);
  };

  const cancelScrub = (event: PointerEvent<HTMLInputElement>) => {
    if (scrubPointerIdRef.current !== null && event.pointerId !== scrubPointerIdRef.current) return;
    if (scrubRef.current === null) return;
    scrubRef.current = null;
    scrubPointerIdRef.current = null;
    setScrubbing(false);
    onSeekScrubbingChange(false);
    setSeekAiming(false);
    paintScrub(clock.readMs());
  };

  return (
    <div
      ref={progressRef}
      className={styles.progress}
      data-playing={(!inert && advancing) || undefined}
      data-lifted={lifted || undefined}
      data-seek-active={seekActive || undefined}
      data-scrubbing={scrubbing || undefined}
      data-volume-mode={volumeMode || undefined}
      data-volume-active={volumeLift || undefined}
      data-vol-scrubbing={volScrubbing || undefined}
      data-muted={(muted && volume > 0) || undefined}
    >
      <span className={styles.fill} aria-hidden="true">
        <span className={styles.fillTrack}>
          <span ref={fillBarRef} className={styles.fillBar} />
        </span>
      </span>
      <span className={styles.seekTrack} aria-hidden="true">
        <span ref={seekFillRef} className={styles.seekFill} />
        <span className={styles.volGhost} style={{ transform: `scaleX(${savedVolRatio})` }} />
        <span className={styles.volFill} style={{ transform: `scaleX(${volRatio})` }} />
      </span>
      <div
        className={styles.seek}
        onPointerDown={(event) => {
          if (event.button !== 0 || !event.isPrimary) return;
          // 끄는 동안에는 포인터가 막대를 벗어나도 입력이 계속 받는다. 놓을 때까지 떠난 것으로 치지 않아 시간 표시도 남는다.
          if (event.target instanceof HTMLInputElement) {
            try {
              event.target.setPointerCapture(event.pointerId);
            } catch {
              // 포인터 캡처가 지원되지 않거나 이미 종료된 합성 이벤트는 무시한다.
            }
          }
          aimAt(event);
        }}
        onPointerMove={aimAt}
        onPointerLeave={() => setSeekAiming(false)}
      >
        <input
          ref={inputRef}
          type="range"
          className={styles.seekInput}
          min={0}
          max={durationMs || 1}
          step={100}
          defaultValue={0}
          aria-label="재생 위치"
          onFocus={(event) => {
            if (!event.currentTarget.matches(":focus-visible")) return;
            markSeekTouched();
            setSeekFocused(true);
          }}
          onBlur={() => setSeekFocused(false)}
          onPointerDown={(event) => {
            if (event.button !== 0 || !event.isPrimary) return;
            markSeekTouched();
            scrubRef.current = Number(event.currentTarget.value);
            scrubPointerIdRef.current = event.pointerId;
            setScrubbing(true);
            onSeekScrubbingChange(true);
          }}
          onChange={(event) => {
            const ms = Number(event.currentTarget.value);
            if (scrubRef.current === null) {
              // 키보드로 옮긴 경우(Home·End 등)는 바로 이동한다.
              seek(ms);
              return;
            }
            scrubRef.current = ms;
            paintScrub(ms);
          }}
          onPointerUp={commitScrub}
          onPointerCancel={cancelScrub}
          onLostPointerCapture={cancelScrub}
          onKeyDown={(event) => {
            // 입력의 한 칸(0.1초)은 마우스로 짚는 정밀도라 키보드로는 너무 잘다. 화살표는 5초씩 옮긴다.
            const forward = event.key === "ArrowRight" || event.key === "ArrowUp";
            if (!forward && event.key !== "ArrowLeft" && event.key !== "ArrowDown") return;
            event.preventDefault();
            seek(readMs() + (forward ? SEEK_STEP_MS : -SEEK_STEP_MS));
          }}
        />
        {showSeekTip ? <span ref={seekTipRef} className={styles.seekTime} aria-hidden="true" /> : null}
      </div>
      <div
        ref={volHitRef}
        className={styles.volHit}
        onPointerEnter={(event) => {
          if (event.pointerType === "touch") return;
          onVolBarEnter();
        }}
        onPointerLeave={(event) => {
          if (event.pointerType === "touch") return;
          setVolAiming(false);
          onVolBarLeave();
        }}
        onPointerDown={(event) => {
          if (event.button !== 0 || !event.isPrimary) return;
          if (event.target instanceof HTMLInputElement) {
            try {
              event.target.setPointerCapture(event.pointerId);
            } catch {
              // 포인터 캡처 실패 시에도 기본 range 입력은 유지한다.
            }
          }
          volAimAt(event);
          onVolScrubStart();
        }}
        onPointerMove={volAimAt}
        onPointerUp={endVolScrub}
        onPointerCancel={endVolScrub}
      >
        <input
          type="range"
          className={styles.volInput}
          min={0}
          max={100}
          step={1}
          value={shownVolume}
          aria-label="볼륨"
          aria-valuetext={muted ? "음소거" : `${shownVolume}%`}
          onFocus={(event) => {
            if (event.currentTarget.matches(":focus-visible")) onVolInputFocus();
          }}
          onBlur={onVolInputBlur}
          onChange={(event) => setVolume(Number(event.currentTarget.value))}
          onLostPointerCapture={endVolScrub}
          onKeyDown={(event) => {
            if (event.key === "ArrowRight" || event.key === "ArrowUp") {
              event.preventDefault();
              onVolKeyStep(VOL_STEP);
            } else if (event.key === "ArrowLeft" || event.key === "ArrowDown") {
              event.preventDefault();
              onVolKeyStep(-VOL_STEP);
            }
          }}
        />
        {showVolTip ? <span ref={volTipRef} className={styles.seekTime} aria-hidden="true" /> : null}
      </div>
    </div>
  );
}, areProgressPropsEqual);
