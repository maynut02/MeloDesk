import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type FocusEvent,
  type KeyboardEvent,
  type PointerEvent,
  type RefObject,
} from "react";
import button from "@/components/Button.module.css";
import { VolumeIcon, VolumeLowIcon, VolumeOffIcon } from "@/components/icons";
import { IconSwapGroup } from "@/components/IconSwap";
import { MarqueeText } from "@/components/MarqueeText";
import { formatTime } from "@/lib/lyrics";
import { useCoarsePointer } from "@/lib/motion";
import { playbackMessages, type PlaybackError } from "@/lib/player";
import type { LyricLine } from "@/lib/song";
import { useCurrentLyric } from "./useCurrentLyric";
import { useProgressBarAnimation, type Clock } from "./usePlaybackClock";
import type { Player } from "./usePlayer";
import styles from "./MiniPillProgress.module.css";

/** 재생바가 알약 뒤로 내려가는 전환이 끝난 뒤 숨은 애니메이션·상태를 정리하기까지의 여유(ms) */
const SEEK_TUCK_MS = 450;
/** 볼륨 버튼과 볼륨바 사이를 대각선으로 오갈 때 모드가 끊기지 않게 주는 짧은 유예(ms) */
const VOL_LEAVE_GRACE_MS = 100;
/** 휠·키보드로 음량을 조절할 때 막대 위 % 표시를 유지하는 시간(ms) */
const VOL_WHEEL_TIP_MS = 700;
/** 마우스 휠·키보드 화살표 한 번에 바꾸는 음량(%) */
export const VOL_STEP = 5;
/** 재생바에 키보드 초점이 있을 때 화살표 한 번에 옮기는 시간 */
export const SEEK_STEP_MS = 5000;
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

type UseMiniPillControlsOptions = {
  pillRef: RefObject<HTMLDivElement | null>;
  controlsRef: RefObject<HTMLSpanElement | null>;
  player: Player;
  /** 활성 상태(MiniPlayer는 !inert, MiniApp은 track !== null). */
  enabled: boolean;
  /** 상단 재생바·볼륨바를 일시 억제하는 조건(MiniPlayer는 스와이프 중, MiniApp은 위쪽 큐 열림). */
  suppressed: boolean;
  /** 마우스 휠 음량 조절을 받을 범위("volume": 볼륨 버튼+볼륨바, "pill": 알약 전체+볼륨바). */
  wheelScope: "volume" | "pill";
};

/**
 * 앱 내 미니 플레이어와 데스크톱 플로팅 미니 알약이 공유하는 호버·모핑 볼륨바·휠·터치·치수 측정 컨트롤러.
 * 볼륨 버튼 중심(`--vol-left`, `--vol-right`)을 rAF 병합 ResizeObserver로 추적한다.
 */
export function useMiniPillControls({
  pillRef,
  controlsRef,
  player,
  enabled,
  suppressed,
  wheelScope,
}: UseMiniPillControlsOptions) {
  const { readSound, setVolume, toggleMute } = player;
  const progressRef = useRef<HTMLDivElement>(null);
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
  const enabledRef = useRef(enabled);
  useLayoutEffect(() => {
    enabledRef.current = enabled;
  });

  useEffect(
    () => () => {
      window.clearTimeout(hoverTailRef.current);
      window.clearTimeout(volLeaveTimerRef.current);
      window.clearTimeout(volTailTimerRef.current);
      window.clearTimeout(wheelTipTimerRef.current);
    },
    [],
  );

  // 볼륨 버튼의 가로 중심을 알약 기준으로 재어 --vol-left·--vol-right에 반영한다.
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
  }, [pillRef, controlsRef, enabled]);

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

  // 마우스 휠은 passive가 아닌 네이티브 리스너로 페이지 스크롤을 막고 음량을 ±5%씩 조절한다.
  useEffect(() => {
    const primary = wheelScope === "pill" ? pillRef.current : volumeWrapRef.current;
    const targets = [primary, volHitRef.current].filter((el): el is HTMLElement => el !== null);
    if (targets.length === 0) return;
    const onWheel = (event: WheelEvent) => {
      if (!enabledRef.current || event.deltaY === 0) return;
      event.preventDefault();
      event.stopPropagation();
      stepVolume(event.deltaY < 0 ? VOL_STEP : -VOL_STEP);
    };
    for (const target of targets) target.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      for (const target of targets) target.removeEventListener("wheel", onWheel);
    };
  }, [pillRef, wheelScope, enabled, stepVolume]);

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

  const onPillPointerEnter = (event: PointerEvent<HTMLDivElement>) => {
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
  };

  const onPillPointerLeave = (event: PointerEvent<HTMLDivElement>) => {
    if (event.pointerType === "touch") return;
    miniHoveredRef.current = false;
    setHovered(false);
    window.clearTimeout(hoverTailRef.current);
    hoverTailRef.current = window.setTimeout(() => {
      setHoverTail(false);
      if (!inVolBtnRef.current && !inVolBarRef.current) setVolTail(false);
    }, SEEK_TUCK_MS);
  };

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

  const canVolume = enabled && volBtnVisible && !seekScrubbing && !suppressed;
  const activeVolTouch = volTouchOpen && canVolume;
  const volumeEngaged =
    canVolume && (volHover || volScrubbing || volBtnFocused || volInputFocused || wheelTip || activeVolTouch);
  const volumeMode = canVolume && (volumeEngaged || (!hovered && hoverTail && volTail));
  const volumeLift = canVolume && (volScrubbing || volBtnFocused || volInputFocused || wheelTip || activeVolTouch);

  const onVolumeClick = () => {
    const isTouch = lastVolPointerTypeRef.current === "touch";
    lastVolPointerTypeRef.current = "";
    if (isTouch && !suppressed && !activeVolTouch) {
      setVolTouchOpen(true);
      flashWheelTip();
      return;
    }
    toggleMute();
    if (isTouch) flashWheelTip();
  };

  return {
    volumeMode,
    wheelTip,
    stepVolume,
    flashWheelTip,
    pillHandlers: {
      onPointerEnter: onPillPointerEnter,
      onPointerLeave: onPillPointerLeave,
    },
    progressProps: {
      progressRef,
      volHitRef,
      enabled,
      suppressed,
      hovered,
      hoverTail,
      coarsePointer,
      volumeMode,
      volumeLift,
      volScrubbing,
      wheelTip,
      onSeekScrubbingChange: setSeekScrubbing,
      onVolBarEnter: handleVolBarEnter,
      onVolBarLeave: handleVolBarLeave,
      onVolScrubStart: handleVolScrubStart,
      onVolScrubEnd: handleVolScrubEnd,
      onVolInputFocus: handleVolInputFocus,
      onVolInputBlur: handleVolInputBlur,
      onVolKeyStep: stepVolume,
    },
    volumeButtonProps: {
      volumeWrapRef,
      volumeBtnRef,
      volume: player.volume,
      muted: player.muted,
      onWrapPointerEnter: (event: PointerEvent<HTMLSpanElement>) => {
        if (event.pointerType === "touch") return;
        enterVolZone("btn");
      },
      onWrapPointerLeave: (event: PointerEvent<HTMLSpanElement>) => {
        if (event.pointerType === "touch") return;
        leaveVolZone("btn");
      },
      onPointerDown: (event: PointerEvent<HTMLButtonElement>) => {
        lastVolPointerTypeRef.current = event.pointerType;
      },
      onClick: onVolumeClick,
      onFocus: (event: FocusEvent<HTMLButtonElement>) => {
        if (event.currentTarget.matches(":focus-visible")) setVolBtnFocused(true);
      },
      onBlur: () => setVolBtnFocused(false),
      onKeyDown: onVolumeButtonKeyDown,
    },
  };
}

/**
 * 제목 자리. 가사를 부르는 동안은 지금 가사 한 줄이 제목 자리를 차지하고, 제목·아티스트는 그 아래 한 줄로 작게 내려간다.
 * 첫 줄 전, 간주 중, 가사가 없거나 시각 없는 가사일 때는 제목과 아티스트를 보인다. 줄이 바뀔 때만 다시 그린다.
 */
export const MiniNowLine = memo(function MiniNowLine({
  title,
  artist,
  error,
  lines,
  clock,
}: {
  title: string;
  artist: string;
  error: PlaybackError | null;
  lines: readonly LyricLine[];
  clock: Clock;
}) {
  const lyric = useCurrentLyric(lines, clock);

  if (error || lyric === null) {
    return (
      <span className={styles.text}>
        <span key="title" className={styles.primary}>
          <MarqueeText text={title} singleLine />
        </span>
        {error && error !== "account" ? (
          <span role="alert" className={styles.secondary}>{playbackMessages[error]}</span>
        ) : (
          <span className={styles.secondary}>{artist}</span>
        )}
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
        <MarqueeText text={`${title} - ${artist}`} singleLine />
      </span>
    </span>
  );
});

type VolumeButtonProps = ReturnType<typeof useMiniPillControls>["volumeButtonProps"] & {
  wrapClassName?: string;
};

export function MiniPillVolumeButton({
  volumeWrapRef,
  volumeBtnRef,
  volume,
  muted,
  wrapClassName,
  onWrapPointerEnter,
  onWrapPointerLeave,
  onPointerDown,
  onClick,
  onFocus,
  onBlur,
  onKeyDown,
}: VolumeButtonProps) {
  return (
    <span
      ref={volumeWrapRef}
      className={wrapClassName ? `${styles.volumeWrap} ${wrapClassName}` : styles.volumeWrap}
      onPointerEnter={onWrapPointerEnter}
      onPointerLeave={onWrapPointerLeave}
    >
      <button
        ref={volumeBtnRef}
        type="button"
        className={`${button.icon} ${button.muted} ${styles.button} ${styles.volumeButton}`}
        aria-label={muted ? "음소거 해제" : "음소거"}
        aria-pressed={muted}
        onPointerDown={onPointerDown}
        onClick={onClick}
        onFocus={onFocus}
        onBlur={onBlur}
        onKeyDown={onKeyDown}
      >
        <IconSwapGroup
          current={muted || volume === 0 ? "off" : volume < 50 ? "low" : "high"}
          items={VOLUME_ICONS}
        />
      </button>
    </span>
  );
}

export type MiniPillProgressProps = {
  progressRef: RefObject<HTMLDivElement | null>;
  volHitRef: RefObject<HTMLDivElement | null>;
  volHitClassName?: string;
  player: Player;
  clock: Clock;
  enabled: boolean;
  suppressed: boolean;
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

function areProgressPropsEqual(prev: MiniPillProgressProps, next: MiniPillProgressProps): boolean {
  return (
    prev.progressRef === next.progressRef &&
    prev.volHitRef === next.volHitRef &&
    prev.volHitClassName === next.volHitClassName &&
    prev.clock === next.clock &&
    prev.enabled === next.enabled &&
    prev.suppressed === next.suppressed &&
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
 * 진행 표시와 모핑 재생바/볼륨바(순수 GPU WAAPI scaleX 0Hz + 1Hz 접근성 시각 + 120Hz+ DOM ref 말풍선).
 */
export const MiniPillProgress = memo(function MiniPillProgress({
  progressRef,
  volHitRef,
  volHitClassName,
  player,
  clock,
  enabled,
  suppressed,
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
}: MiniPillProgressProps) {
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
  const [wasSuppressed, setWasSuppressed] = useState(suppressed);
  if (suppressed !== wasSuppressed) {
    setWasSuppressed(suppressed);
    if (suppressed) {
      if (seekAiming) setSeekAiming(false);
      if (volAiming) setVolAiming(false);
    }
  }
  const shownSecRef = useRef(-1);

  const wantSeek = enabled && !suppressed && (hovered || scrubbing || seekFocused || coarsePointer);
  const seekActive = enabled && !suppressed && (wantSeek || hoverTail || seekTail) && !volumeMode;
  const lifted = enabled && !suppressed && (scrubbing || volScrubbing || volumeLift || seekFocused);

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
  useProgressBarAnimation(fillBarRef, clock, { active: enabled && advancing, durationMs, scrubbing });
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

  const showSeekTip = !suppressed && !volumeMode && seekAiming;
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
  const showVolTip = !suppressed && volumeMode && (volScrubbing || volAiming || wheelTip);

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
      data-mini-progress=""
      data-playing={(enabled && advancing) || undefined}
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
        className={volHitClassName ? `${styles.volHit} ${volHitClassName}` : styles.volHit}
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
