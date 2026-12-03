import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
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
  type PointerEvent,
  type RefObject,
} from "react";
import button from "@/components/Button.module.css";
import {
  DiscIcon,
  ExitMiniPlayerIcon,
  NextIcon,
  PauseIcon,
  PlayIcon,
  PreviousIcon,
  QueueIcon,
  VolumeIcon,
  VolumeLowIcon,
  VolumeOffIcon,
} from "@/components/icons";
import { IconSwap, IconSwapGroup } from "@/components/IconSwap";
import { MarqueeText } from "@/components/MarqueeText";
import { useAlbumColors } from "@/components/player/useAlbumColors";
import { useCurrentLyric } from "@/components/player/useCurrentLyric";
import { usePlaybackClock, useProgressBarAnimation, type Clock } from "@/components/player/usePlaybackClock";
import type { Player } from "@/components/player/usePlayer";
import { formatTime } from "@/lib/lyrics";
import { useCoarsePointer } from "@/lib/motion";
import type { LyricLine } from "@/lib/song";
import { smallThumbnailUrl } from "@/lib/youtube";
import {
  MINI_QUEUE_STATE_EVENT,
  prefersReducedMotion,
  type MiniQueueEvent,
  type MiniQueueSide,
  type MiniQueueState,
} from "./miniQueue";
import { useMiniPlayerState } from "./useMiniPlayerState";
import styles from "./MiniPill.module.css";

/** 재생바가 알약 뒤로 내려가는 전환이 끝난 뒤 숨은 애니메이션·상태를 정리하기까지의 여유(ms) */
const SEEK_TUCK_MS = 450;
const VOL_LEAVE_GRACE_MS = 100;
const VOL_WHEEL_TIP_MS = 700;
const VOL_STEP = 5;
const SEEK_STEP_MS = 5000;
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

/**
 * 항상 모든 창 위에 떠 있는 투명 알약 데스크톱 미니 플레이어(`mini.html`, 고정 높이 156px).
 * - 좌우 끝 리사이즈 핸들(360~720px)로 알약과 귀속 재생목록 창(`mini-queue.html`)의 폭을 원자적으로 함께 조절한다.
 * - 재생목록 버튼(또는 Q)을 누르면 별도 소유 창(`mini-queue.html`)이 화면 여유 공간에 따라 알약 위/아래로 열린다.
 * - 위쪽(`side === "up"`)으로 열려 있는 동안은 상단 재생바·볼륨바를 알약 안으로 접어 위 창 진입 경로를 방해하지 않는다.
 * - 호버 시 위로 튀어오르는 재생바·모핑 볼륨바, 실시간 싱크 가사, 드래그 이동·더블클릭 복귀를 지원한다.
 */
export function MiniApp() {
  const { track, title, artist, lines, alone, hasNext, player, previous, next, exitMini } = useMiniPlayerState();
  const { playing, advancing, clockVersion, volume, muted, readMs, readSound, togglePlay, seek, setVolume, toggleMute } = player;
  const clock = usePlaybackClock(readMs, advancing && track !== null, clockVersion);
  const colors = useAlbumColors(track?.videoId ?? "");

  const [shown, setShown] = useState(false);
  const [queueOpen, setQueueOpen] = useState(false);
  const [queueSide, setQueueSide] = useState<MiniQueueSide>("down");

  const pillRef = useRef<HTMLDivElement>(null);
  const progressRef = useRef<HTMLDivElement>(null);
  const controlsRef = useRef<HTMLSpanElement>(null);
  const volumeWrapRef = useRef<HTMLSpanElement>(null);
  const volumeBtnRef = useRef<HTMLButtonElement>(null);
  const volHitRef = useRef<HTMLDivElement>(null);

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
  const queueOpRef = useRef(0);
  const queueOpenRef = useRef(false);
  const lastDownRef = useRef({ at: 0, x: 0, y: 0 });

  useEffect(() => {
    document.title = title ? (artist ? `${title} - ${artist} | MeloDesk` : `${title} | MeloDesk`) : "MeloDesk";
  }, [title, artist]);

  // 미니 플레이어 창 전역에서 브라우저 기본 우클릭 컨텍스트 메뉴를 차단한다(WebView2 설정과 이중 방어).
  useEffect(() => {
    const blockContextMenu = (event: globalThis.MouseEvent) => {
      event.preventDefault();
    };
    window.addEventListener("contextmenu", blockContextMenu, { capture: true });
    return () => window.removeEventListener("contextmenu", blockContextMenu, { capture: true });
  }, []);

  useEffect(() => {
    let live = true;
    let stopReveal: (() => void) | null = null;
    let stopQueueState: (() => void) | null = null;

    void listen("mini:reveal", () => {
      if (live) setShown(true);
    }).then(
      (unlisten) => {
        if (live) stopReveal = unlisten;
        else unlisten();
      },
      () => {},
    );

    void listen<MiniQueueEvent>(MINI_QUEUE_STATE_EVENT, (event) => {
      if (!live) return;
      queueOpRef.current += 1;
      const { open, side } = event.payload;
      queueOpenRef.current = open;
      setQueueOpen(open);
      setQueueSide(side);
    }).then(
      (unlisten) => {
        if (live) stopQueueState = unlisten;
        else unlisten();
      },
      () => {},
    );

    void document.fonts.ready.then(() => {
      if (!live) return;
      setShown(true);
      void invoke("mini_ready").catch(() => {});
    });

    return () => {
      live = false;
      stopReveal?.();
      stopQueueState?.();
    };
  }, []);

  useEffect(
    () => () => {
      window.clearTimeout(hoverTailRef.current);
      window.clearTimeout(volLeaveTimerRef.current);
      window.clearTimeout(volTailTimerRef.current);
      window.clearTimeout(wheelTipTimerRef.current);
    },
    [],
  );

  const requestQueueOpen = useCallback(async (open: boolean) => {
    const op = ++queueOpRef.current;
    queueOpenRef.current = open;
    const reducedMotion = prefersReducedMotion();

    if (open) {
      try {
        const state = await invoke<MiniQueueState>("mini_set_queue_open", {
          open: true,
          reducedMotion,
        });
        if (op !== queueOpRef.current) return;
        queueOpenRef.current = state.open;
        setQueueOpen(state.open);
        setQueueSide(state.side);
      } catch {
        if (op === queueOpRef.current) {
          queueOpenRef.current = false;
          setQueueOpen(false);
        }
      }
    } else {
      setQueueOpen(false);
      try {
        const state = await invoke<MiniQueueState>("mini_set_queue_open", {
          open: false,
          animateOnly: true,
          reducedMotion,
        });
        if (op !== queueOpRef.current) return;
        queueOpenRef.current = state.open;
        setQueueOpen(state.open);
        setQueueSide(state.side);
      } catch {
        // 비-Tauri 미리보기 환경에서도 닫힘 상태를 유지한다.
      }
    }
  }, []);

  const toggleQueue = useCallback(() => {
    void requestQueueOpen(!queueOpenRef.current);
  }, [requestQueueOpen]);

  const hasTrack = track !== null;
  const navStateRef = useRef({ hasTrack, alone, hasNext });
  useLayoutEffect(() => {
    navStateRef.current = { hasTrack, alone, hasNext };
  });

  // 볼륨 버튼 정중앙 위에 모핑 볼륨바(--vol-left, --vol-right)를 맞춘다(좌우 리사이즈 포함 rAF 병합 대응).
  useLayoutEffect(() => {
    const pill = pillRef.current;
    const progress = progressRef.current;
    const btn = volumeBtnRef.current;
    const controls = controlsRef.current;
    if (!pill || !progress || !btn) return;

    let rafId = 0;
    let lastVisible: boolean | null = null;
    let lastLeft = "";
    let lastRight = "";
    let rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;

    const measure = () => {
      const pillRect = pill.getBoundingClientRect();
      const btnRect = btn.getBoundingClientRect();
      const visible = pillRect.width > 0 && btnRect.width > 0;
      if (visible !== lastVisible) {
        lastVisible = visible;
        setVolBtnVisible(visible);
      }
      if (!visible) return;
      const side = pillRect.height / 2;
      const width = Math.min(VOL_BAR_WIDTH_REM * rem, Math.max(0, pillRect.width - 2 * side));
      const center = btnRect.left + btnRect.width / 2 - pillRect.left;
      const minLeft = side;
      const maxLeft = Math.max(minLeft, pillRect.width - side - width);
      const left = Math.min(maxLeft, Math.max(minLeft, center - width / 2));
      const right = Math.max(side, pillRect.width - (left + width));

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
    observer.observe(pill);
    if (controls) observer.observe(controls);
    return () => {
      observer.disconnect();
      if (rafId !== 0) window.cancelAnimationFrame(rafId);
    };
  }, [hasTrack]);

  const flashWheelTip = useCallback(() => {
    window.clearTimeout(wheelTipTimerRef.current);
    setWheelTip(true);
    wheelTipTimerRef.current = window.setTimeout(() => setWheelTip(false), VOL_WHEEL_TIP_MS);
  }, []);

  const stepVolume = useCallback(
    (delta: number) => {
      const { volume: current, muted: isMuted } = readSound();
      const base = isMuted ? 0 : current;
      const nextVol = Math.min(100, Math.max(0, base + delta));
      if (nextVol !== base || (isMuted && nextVol > 0)) setVolume(nextVol);
      flashWheelTip();
    },
    [readSound, setVolume, flashWheelTip],
  );

  // 알약 컨트롤 줄·볼륨바 위 휠은 음량 조절(±5%)로 동작한다.
  useEffect(() => {
    const targets = [pillRef.current, volHitRef.current].filter((el): el is HTMLDivElement => el !== null);
    if (targets.length === 0) return;
    const onWheel = (event: WheelEvent) => {
      if (!navStateRef.current.hasTrack || event.deltaY === 0) return;
      event.preventDefault();
      event.stopPropagation();
      stepVolume(event.deltaY < 0 ? VOL_STEP : -VOL_STEP);
    };
    for (const target of targets) target.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      for (const target of targets) target.removeEventListener("wheel", onWheel);
    };
  }, [hasTrack, stepVolume]);

  useEffect(() => {
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if (event.altKey && !event.ctrlKey && !event.shiftKey && !event.metaKey && event.code === "KeyM") {
        event.preventDefault();
        exitMini();
        return;
      }
      if (event.key === "Escape" && !event.ctrlKey && !event.altKey && !event.metaKey) {
        event.preventDefault();
        if (queueOpenRef.current) void requestQueueOpen(false);
        else exitMini();
        return;
      }
      const { hasTrack: activeTrack, alone: isAlone, hasNext: canNext } = navStateRef.current;
      if (!activeTrack) return;
      if (event.target instanceof HTMLInputElement) return;
      if (!event.ctrlKey && !event.altKey && !event.metaKey) {
        if (event.code === "Space") {
          event.preventDefault();
          togglePlay();
        } else if (!event.shiftKey && event.code === "KeyQ") {
          event.preventDefault();
          toggleQueue();
        } else if (event.shiftKey && event.code === "KeyN") {
          if (canNext) {
            event.preventDefault();
            next();
          }
        } else if (event.shiftKey && event.code === "KeyP") {
          if (!isAlone) {
            event.preventDefault();
            previous();
          }
        } else if (!event.shiftKey && event.code === "KeyM") {
          event.preventDefault();
          toggleMute();
          flashWheelTip();
        } else if (!event.shiftKey && event.key === "ArrowRight") {
          event.preventDefault();
          seek(readMs() + SEEK_STEP_MS);
        } else if (!event.shiftKey && event.key === "ArrowLeft") {
          event.preventDefault();
          seek(readMs() - SEEK_STEP_MS);
        } else if (!event.shiftKey && event.key === "ArrowUp") {
          event.preventDefault();
          stepVolume(VOL_STEP);
        } else if (!event.shiftKey && event.key === "ArrowDown") {
          event.preventDefault();
          stepVolume(-VOL_STEP);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    togglePlay,
    toggleQueue,
    requestQueueOpen,
    next,
    previous,
    toggleMute,
    seek,
    readMs,
    stepVolume,
    flashWheelTip,
    exitMini,
  ]);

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

  const onDragPointerDown = useCallback(
    (event: PointerEvent<HTMLElement>) => {
      if (!event.isPrimary || event.button !== 0 || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) {
        return;
      }
      if (event.target instanceof Element && event.target.closest("button, input")) return;
      event.preventDefault();
      if (document.activeElement instanceof HTMLElement && document.activeElement !== document.body) {
        document.activeElement.blur();
      }
      const pointerId = event.pointerId;
      const pointerType = event.pointerType;
      const isTouch = pointerType === "touch";
      const now = event.timeStamp;
      const last = lastDownRef.current;
      const doubleDist = isTouch ? 18 : 6;
      const isDouble =
        event.detail >= 2 ||
        (last.at > 0 && now - last.at <= 450 && Math.hypot(event.clientX - last.x, event.clientY - last.y) <= doubleDist);
      if (isDouble) {
        lastDownRef.current = { at: 0, x: 0, y: 0 };
        exitMini();
        return;
      }

      lastDownRef.current = { at: now, x: event.clientX, y: event.clientY };
      const startX = event.clientX;
      const startY = event.clientY;
      const dragThreshold = isTouch ? 8 : 4;
      const stop = () => {
        window.removeEventListener("pointermove", onMove, true);
        window.removeEventListener("pointerup", onUp, true);
        window.removeEventListener("pointercancel", onUp, true);
        window.removeEventListener("blur", stop);
      };
      const onUp = (up: globalThis.PointerEvent) => {
        if (up.pointerId === pointerId) stop();
      };
      const onMove = (move: globalThis.PointerEvent) => {
        if (move.pointerId !== pointerId) return;
        if (pointerType === "mouse" && (move.buttons & 1) === 0) {
          stop();
          return;
        }
        if (Math.hypot(move.clientX - startX, move.clientY - startY) >= dragThreshold) {
          stop();
          lastDownRef.current = { at: 0, x: 0, y: 0 };
          void invoke("plugin:window|start_dragging").catch(() => {});
        }
      };
      window.addEventListener("pointermove", onMove, true);
      window.addEventListener("pointerup", onUp, true);
      window.addEventListener("pointercancel", onUp, true);
      window.addEventListener("blur", stop);
    },
    [exitMini],
  );

  const onResizeLeft = useCallback((event: PointerEvent<HTMLDivElement>) => {
    if (!event.isPrimary || event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    void invoke("mini_start_resize", { leftEdge: true }).catch(() => {});
  }, []);

  const onResizeRight = useCallback((event: PointerEvent<HTMLDivElement>) => {
    if (!event.isPrimary || event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    void invoke("mini_start_resize", { leftEdge: false }).catch(() => {});
  }, []);

  const stageStyle = useMemo<CSSProperties | undefined>(
    () => (track && colors ? ({ "--surface": colors.surface } as CSSProperties) : undefined),
    [track, colors],
  );

  const queueAbove = queueOpen && queueSide === "up";
  const canVolume = track !== null && volBtnVisible && !seekScrubbing && !queueAbove;
  const activeVolTouch = volTouchOpen && canVolume;
  const volumeEngaged =
    canVolume && (volHover || volScrubbing || volBtnFocused || volInputFocused || wheelTip || activeVolTouch);
  const volumeMode = canVolume && (volumeEngaged || (!hovered && hoverTail && volTail));
  const volumeLift = canVolume && (volScrubbing || volBtnFocused || volInputFocused || wheelTip || activeVolTouch);

  return (
    <div
      className={styles.stage}
      style={stageStyle}
      data-surface=""
      data-shown={shown || undefined}
      data-queue-above={queueAbove || undefined}
    >
      <div className={styles.shell}>
        <div className={styles.pillSurface}>
          <div className={`${styles.resizeHandle} ${styles.resizeLeft}`} onPointerDown={onResizeLeft} />
          <div className={`${styles.resizeHandle} ${styles.resizeRight}`} onPointerDown={onResizeRight} />
        </div>

        <div
          ref={pillRef}
          className={styles.pill}
          role="region"
          aria-label="미니 플레이어"
          data-volume-mode={volumeMode || undefined}
          data-queue-above={queueAbove || undefined}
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
          {track ? (
            <Progress
              progressRef={progressRef}
              volHitRef={volHitRef}
              player={player}
              clock={clock}
              hovered={hovered}
              hoverTail={hoverTail}
              coarsePointer={coarsePointer}
              queueAbove={queueAbove}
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
          ) : null}

          <div className={styles.dragSurface} onPointerDown={onDragPointerDown} />

          {track ? (
            <img
              className={styles.thumb}
              src={smallThumbnailUrl(track.videoId)}
              width={48}
              height={48}
              decoding="async"
              alt=""
              draggable={false}
            />
          ) : (
            <span className={styles.emptyThumb} aria-hidden="true">
              <DiscIcon />
            </span>
          )}

          {track ? (
            <NowLine title={title} artist={artist} lines={lines} clock={clock} />
          ) : (
            <span className={styles.text}>
              <span className={styles.primary}>재생 중인 곡이 없습니다</span>
              <span className={styles.secondary}>MeloDesk에서 곡을 골라 재생해 보세요</span>
            </span>
          )}

          {track ? (
            <span
              className={styles.inlineVolBadge}
              data-visible={(queueAbove && wheelTip) || undefined}
              aria-hidden="true"
            >
              {muted ? "음소거" : `${volume}%`}
            </span>
          ) : null}

          <span ref={controlsRef} className={styles.controls}>
            {track ? (
              <>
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
                      if (isTouch && !queueAbove && !activeVolTouch) {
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
                    <IconSwapGroup current={muted || volume === 0 ? "off" : volume < 50 ? "low" : "high"} items={VOLUME_ICONS} />
                  </button>
                </span>
                <button
                  type="button"
                  className={`${button.icon} ${styles.button} ${styles.previous}`}
                  aria-label="이전 곡"
                  aria-disabled={alone || undefined}
                  onClick={() => {
                    if (!alone) previous();
                  }}
                >
                  <PreviousIcon />
                </button>
                <button
                  type="button"
                  className={`${button.icon} ${styles.button} ${styles.play}`}
                  aria-label={playing ? "일시정지" : "재생"}
                  onClick={togglePlay}
                >
                  <IconSwap active={playing} on={<PauseIcon />} off={<PlayIcon />} />
                </button>
                <button
                  type="button"
                  className={`${button.icon} ${styles.button} ${styles.next}`}
                  aria-label="다음 곡"
                  aria-disabled={!hasNext || undefined}
                  onClick={() => {
                    if (hasNext) next();
                  }}
                >
                  <NextIcon />
                </button>
                <button
                  type="button"
                  className={`${button.icon} ${button.muted} ${styles.button} ${styles.queueBtn}`}
                  aria-label="현재 재생목록"
                  aria-pressed={queueOpen}
                  onClick={toggleQueue}
                >
                  <QueueIcon />
                </button>
              </>
            ) : null}
            <button
              type="button"
              className={`${button.icon} ${button.muted} ${styles.button} ${styles.restore}`}
              aria-label="전체 창으로 돌아가기"
              onClick={exitMini}
            >
              <ExitMiniPlayerIcon />
            </button>
          </span>
        </div>
      </div>
    </div>
  );
}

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
      <span key={lyric.index} className={`${styles.primary} ${styles.lyric}`}>
        {lyric.text}
      </span>
      <span className={styles.secondary}>
        <MarqueeText text={`${title} · ${artist}`} singleLine />
      </span>
    </span>
  );
});

type ProgressProps = {
  progressRef: RefObject<HTMLDivElement | null>;
  volHitRef: RefObject<HTMLDivElement | null>;
  player: Player;
  clock: Clock;
  hovered: boolean;
  hoverTail: boolean;
  coarsePointer: boolean;
  queueAbove: boolean;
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
    prev.hovered === next.hovered &&
    prev.hoverTail === next.hoverTail &&
    prev.coarsePointer === next.coarsePointer &&
    prev.queueAbove === next.queueAbove &&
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

const Progress = memo(function Progress({
  progressRef,
  volHitRef,
  player,
  clock,
  hovered,
  hoverTail,
  coarsePointer,
  queueAbove,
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
  const scrubRef = useRef<number | null>(null);
  const scrubPointerIdRef = useRef<number | null>(null);
  const [scrubbing, setScrubbing] = useState(false);
  const [seekFocused, setSeekFocused] = useState(false);
  const [seekTail, setSeekTail] = useState(false);
  const tailTimerRef = useRef<number | undefined>(undefined);
  const [seekAiming, setSeekAiming] = useState(false);
  const seekAimRatioRef = useRef(0);
  const [volAiming, setVolAiming] = useState(false);
  const volAimRatioRef = useRef(0);
  const [wasVolumeMode, setWasVolumeMode] = useState(volumeMode);
  if (volumeMode !== wasVolumeMode) {
    setWasVolumeMode(volumeMode);
    if (!volumeMode && volAiming) setVolAiming(false);
  }
  const [wasQueueAbove, setWasQueueAbove] = useState(queueAbove);
  if (queueAbove !== wasQueueAbove) {
    setWasQueueAbove(queueAbove);
    if (queueAbove) {
      if (seekAiming) setSeekAiming(false);
      if (volAiming) setVolAiming(false);
    }
  }
  const shownSecRef = useRef(-1);

  const wantSeek = !queueAbove && (hovered || scrubbing || seekFocused || coarsePointer);
  const seekActive = (wantSeek || hoverTail || seekTail) && !volumeMode && !queueAbove;
  const lifted = !queueAbove && (scrubbing || volScrubbing || volumeLift || seekFocused);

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

  useProgressBarAnimation(fillBarRef, clock, { active: advancing, durationMs, scrubbing });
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

  const showSeekTip = !queueAbove && !volumeMode && seekAiming;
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
  const showVolTip = !queueAbove && volumeMode && (volScrubbing || volAiming || wheelTip);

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
      data-playing={advancing || undefined}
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
          if (event.target instanceof HTMLInputElement) {
            try {
              event.target.setPointerCapture(event.pointerId);
            } catch {
              // 포인터 캡처 실패 시에도 기본 range 입력은 유지한다.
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
        {showVolTip ? <span ref={volTipRef} className={styles.volTime} aria-hidden="true" /> : null}
      </div>
    </div>
  );
}, areProgressPropsEqual);
