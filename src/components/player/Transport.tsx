import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ComponentProps,
  type CSSProperties,
  type PointerEvent,
  type ReactNode,
  type Ref,
  type RefObject,
} from "react";
import { ArtistLine } from "@/components/ArtistLinks";
import { toggleLike } from "@/lib/library";
import { formatTime } from "@/lib/lyrics";
import type { Song } from "@/lib/song";
import {
  NextIcon,
  PreviousIcon,
  RepeatIcon,
  RepeatOneIcon,
  TranslationIcon,
  VolumeIcon,
  VolumeLowIcon,
  VolumeOffIcon,
} from "@/components/icons";
import button from "@/components/Button.module.css";
import { IconSwap, IconSwapGroup } from "@/components/IconSwap";
import { MarqueeText } from "@/components/MarqueeText";
import tooltip from "@/components/Tooltip.module.css";
import type { RepeatMode } from "@/lib/queue";
import { useNowPlaying, useQueue } from "./nowPlayingContext";
import { PlaybackButton } from "./PlaybackButton";
import { useProgressBarAnimation, type Clock } from "./usePlaybackClock";
import { useTrackSkip } from "./useTrackSkip";
import type { Player } from "./usePlayer";
import styles from "./Transport.module.css";

const SKIP_MS = 10_000;
/** 마우스 휠 한 번에 바꾸는 음량(%) */
const VOL_STEP = 5;

/** 반복 버튼의 이름. 지금 상태를 말한다(누르면 다음 상태로 넘어간다). */
const REPEAT_LABELS: Record<RepeatMode, string> = { off: "반복", all: "전체 반복", one: "한 곡 반복" };

const VOLUME_ICONS = {
  off: <VolumeOffIcon />,
  low: <VolumeLowIcon />,
  high: <VolumeIcon />,
};

const formatVolumeTip = (ratio: number) => `${Math.round(ratio * 100)}%`;

export type TransportFlipRefs = {
  meta: RefObject<HTMLDivElement | null>;
  progress: RefObject<HTMLDivElement | null>;
  buttons: RefObject<HTMLDivElement | null>;
};

type Props = {
  song: Song;
  player: Player;
  clock: Clock;
  /** 재생 화면이 펼쳐져 보이는지. 접혀 있는 동안은 진행 막대 GPU 애니메이션을 멈춘다. */
  active: boolean;
  /** 서랍(현재 재생목록·관련 항목)이 열려 컴팩트 모드로 압축됐는지 */
  compact?: boolean;
  /** FLIP 공유 요소 전환용 ref 묶음 */
  flipRefs?: TransportFlipRefs;
  /** 오류는 복구 버튼과 함께, 광고는 일반 모드의 제목 위에 표시한다. */
  notice?: ReactNode;
  showTranslation: boolean;
  hasTranslation: boolean;
  onToggleTranslation: () => void;
  /** 단축키 Q로 현재 재생목록을 여닫는다. */
  onToggleQueue: () => void;
  /** 제목·아티스트 오른쪽에 놓을 버튼들(좋아요, 곡 메뉴) */
  actions: ReactNode;
};

function areTransportPropsEqual(prev: Props, next: Props): boolean {
  return (
    prev.song === next.song &&
    prev.clock === next.clock &&
    prev.active === next.active &&
    prev.compact === next.compact &&
    prev.flipRefs === next.flipRefs &&
    prev.notice === next.notice &&
    prev.showTranslation === next.showTranslation &&
    prev.hasTranslation === next.hasTranslation &&
    prev.onToggleTranslation === next.onToggleTranslation &&
    prev.onToggleQueue === next.onToggleQueue &&
    prev.actions === next.actions &&
    prev.player.error === next.player.error &&
    prev.player.playing === next.player.playing &&
    prev.player.advancing === next.player.advancing &&
    prev.player.durationMs === next.player.durationMs &&
    prev.player.seek === next.player.seek &&
    prev.player.togglePlay === next.player.togglePlay &&
    prev.player.readMs === next.player.readMs &&
    prev.player.readSound === next.player.readSound &&
    prev.player.setVolume === next.player.setVolume &&
    prev.player.toggleMute === next.player.toggleMute
  );
}

/**
 * 재생 화면의 상단 조작 막대: 제목·아티스트, 진행 막대, 재생 버튼 줄(번역 표시·이전 곡·재생/일시정지·다음 곡·반복).
 * Fragment로 부모(.top) 그리드의 직접 자식이 되어 서랍 개폐 시 앨범아트와 함께 FLIP으로 이동한다.
 * 하단 음량·현재 재생목록 줄은 그리드 변형·FLIP과 완전히 분리되어 SongPlayer가 독립 플렉스 행으로 둔다.
 * 단축키: Space·K 재생/일시정지, ←·→ 10초 이동, Shift+P·Shift+N 이전·다음 곡, T 번역 표시, Q 현재 재생목록.
 */
export const Transport = memo(function Transport({
  song,
  player,
  clock,
  active,
  compact = false,
  flipRefs,
  notice,
  showTranslation,
  hasTranslation,
  onToggleTranslation,
  onToggleQueue,
  actions,
}: Props) {
  const { advancing, durationMs, seek, togglePlay, readMs, readSound, setVolume, toggleMute } = player;
  const { cycleRepeat } = useNowPlaying();
  const { hasNext, previous, next } = useTrackSkip(player);

  // 전역 키보드 단축키 상태를 ref에 모아 두어 음량·곡 변경마다 window 리스너를 떼었다 다시 붙이지 않는다.
  const shortcutsRef = useRef({
    active,
    cycleRepeat,
    hasNext,
    hasTranslation,
    next,
    onToggleQueue,
    onToggleTranslation,
    previous,
    readMs,
    readSound,
    seek,
    setVolume,
    song,
    toggleMute,
    togglePlay,
  });
  useLayoutEffect(() => {
    shortcutsRef.current = {
      active,
      cycleRepeat,
      hasNext,
      hasTranslation,
      next,
      onToggleQueue,
      onToggleTranslation,
      previous,
      readMs,
      readSound,
      seek,
      setVolume,
      song,
      toggleMute,
      togglePlay,
    };
  });

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.isComposing) return;
      // 버튼·입력 요소는 Space로 누르기, 화살표로 막대 옮기기 같은 자체 키 동작이 있다.
      if (event.target instanceof Element && event.target.closest("button, input, textarea, select, [contenteditable]")) {
        return;
      }
      if (document.querySelector("dialog[open]")) return;
      const current = shortcutsRef.current;
      // event.key는 한글 자판에서 'ㅅ'처럼 바뀌므로 물리 키 위치(code)로 판단한다.
      switch (event.code) {
        case "Space":
        case "KeyK":
          current.togglePlay();
          break;
        case "ArrowLeft":
          if (event.shiftKey) return;
          current.seek(current.readMs() - SKIP_MS);
          break;
        case "ArrowRight":
          if (event.shiftKey) return;
          current.seek(current.readMs() + SKIP_MS);
          break;
        case "ArrowUp": {
          if (!current.active) return;
          const { volume, muted } = current.readSound();
          current.setVolume(Math.min(100, (muted ? 0 : volume) + VOL_STEP));
          break;
        }
        case "ArrowDown": {
          if (!current.active) return;
          const { volume, muted } = current.readSound();
          current.setVolume(Math.max(0, (muted ? 0 : volume) - VOL_STEP));
          break;
        }
        case "KeyM":
          if (event.shiftKey) return;
          current.toggleMute();
          break;
        case "KeyL":
          if (event.shiftKey) return;
          toggleLike({
            videoId: current.song.videoId,
            title: current.song.title,
            artist: current.song.artist,
            durationSec: current.song.info?.durationSec ?? null,
            artTrack: current.song.artTrack ?? undefined,
          });
          break;
        case "KeyR":
          if (event.shiftKey) return;
          current.cycleRepeat();
          break;
        case "KeyT":
          if (current.hasTranslation) current.onToggleTranslation();
          break;
        // 이전·다음 곡은 YouTube와 같은 Shift+P·Shift+N이다. Shift 없이는 아무 일도 없다.
        case "KeyP":
          if (!event.shiftKey) return;
          current.previous();
          break;
        case "KeyN":
          if (!event.shiftKey || !current.hasNext) return;
          current.next();
          break;
        case "KeyQ":
          current.onToggleQueue();
          break;
        default:
          return;
      }
      event.preventDefault();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  return (
    <>
      <div ref={flipRefs?.meta} className={styles.meta} data-compact={compact || undefined}>
        <div className={styles.metaText}>
          {!compact && !player.error ? notice : null}
          <h1 className={styles.title}>
            <MarqueeText text={song.title} />
          </h1>
          <p className={styles.artist}>
            <ArtistLine names={song.artists} ids={song.info?.artistIds} fallback={song.artist} />
          </p>
        </div>
        {!compact ? (
          <div className={styles.metaActions} data-full-only="">
            {actions}
          </div>
        ) : null}
      </div>

      <TransportProgress
        progressRef={flipRefs?.progress}
        clock={clock}
        active={active}
        advancing={advancing}
        durationMs={durationMs}
        compact={compact}
        seek={seek}
      />

      <div ref={flipRefs?.buttons} className={styles.buttons} data-compact={compact || undefined}>
        {!compact ? (
          <button
            type="button"
            className={`${button.icon} ${styles.toggle}`}
            data-full-only=""
            aria-label={!hasTranslation ? "번역 없음" : "번역 표시"}
            aria-pressed={showTranslation}
            data-tooltip=""
            data-shortcut="T"
            aria-disabled={!hasTranslation || undefined}
            onClick={() => {
              if (hasTranslation) onToggleTranslation();
            }}
          >
            <IconSwap active={showTranslation} on={<TranslationIcon solid />} off={<TranslationIcon />} />
          </button>
        ) : null}
        <button
          type="button"
          className={`${button.icon} ${styles.jump}`}
          aria-label="이전 곡"
          data-tooltip=""
          data-shortcut="Shift+P"
          onClick={previous}
        >
          <PreviousIcon />
        </button>
        {player.error && notice ? (
          <div className={styles.recovery}>
            {notice}
            <PlaybackButton player={player} className={styles.play} />
          </div>
        ) : (
          <PlaybackButton player={player} className={styles.play} />
        )}
        <button
          type="button"
          className={`${button.icon} ${styles.jump}`}
          aria-label="다음 곡"
          data-tooltip=""
          data-shortcut="Shift+N"
          aria-disabled={!hasNext || undefined}
          onClick={() => {
            if (hasNext) next();
          }}
        >
          <NextIcon />
        </button>
        {!compact ? <RepeatButton className={`${button.icon} ${styles.toggle}`} fullOnly /> : null}
      </div>
    </>
  );
}, areTransportPropsEqual);

type TransportProgressProps = {
  progressRef?: RefObject<HTMLDivElement | null>;
  clock: Clock;
  active: boolean;
  advancing: boolean;
  durationMs: number;
  compact: boolean;
  seek: (ms: number) => void;
};

/**
 * 진행 막대와 경과·남은 시간 표시.
 * 정수 초 경계(1Hz) 및 드래그 중 시간 텍스트와 `aria-valuetext`를 DOM ref로 직접 갱신해
 * 재생 중 React 재렌더가 0Hz로 유지된다(제목·아티스트·버튼 줄로 전파되지 않는다).
 */
const TransportProgress = memo(function TransportProgress({
  progressRef,
  clock,
  active,
  advancing,
  durationMs,
  compact,
  seek,
}: TransportProgressProps) {
  const rangeRef = useRef<HTMLInputElement>(null);
  const seekFillRef = useRef<HTMLDivElement>(null);
  const elapsedRef = useRef<HTMLSpanElement>(null);
  const remainingRef = useRef<HTMLSpanElement>(null);
  /** 드래그 중인 막대 위치(ms). null이면 드래그 중이 아니다. */
  const scrubRef = useRef<number | null>(null);
  const [scrubbing, setScrubbing] = useState(false);
  const shownSecRef = useRef(-1);

  // 재생 위치 막대 채움은 순수 GPU 합성기 WAAPI(scaleX, 120fps·144fps+, JS 0Hz)로 흐른다.
  useProgressBarAnimation(seekFillRef, clock, { active: active && advancing, durationMs, scrubbing });

  const writeTimeText = useCallback((sec: number, durMs: number) => {
    const elapsedMs = sec * 1000;
    const elapsedText = formatTime(elapsedMs);
    if (rangeRef.current) {
      rangeRef.current.setAttribute("aria-valuetext", `${elapsedText} / ${formatTime(durMs)}`);
    }
    if (elapsedRef.current) elapsedRef.current.textContent = elapsedText;
    if (remainingRef.current) remainingRef.current.textContent = `-${formatTime(durMs - elapsedMs)}`;
  }, []);

  // 첫 렌더·길이 변경·서랍 개폐로 시간 span이 다시 마운트될 때 페인트 전에 즉시 현재 시각을 채운다.
  useLayoutEffect(() => {
    const ms = scrubRef.current ?? clock.readMs();
    if (rangeRef.current) rangeRef.current.value = String(Math.round(ms));
    const sec = Math.floor(ms / 1000);
    shownSecRef.current = sec;
    writeTimeText(sec, durationMs);
  }, [clock, durationMs, compact, writeTimeText]);

  const paintScrub = useCallback(
    (ms: number) => {
      const ratio = durationMs > 0 ? Math.min(1, Math.max(0, ms / durationMs)) : 0;
      if (seekFillRef.current) seekFillRef.current.style.transform = `scaleX(${ratio})`;
      if (rangeRef.current) rangeRef.current.value = String(Math.round(ms));
      const sec = Math.floor(ms / 1000);
      if (sec !== shownSecRef.current) {
        shownSecRef.current = sec;
        writeTimeText(sec, durationMs);
      }
    },
    [durationMs, writeTimeText],
  );

  // 경과·남은 시간 텍스트와 range 입력은 정수 초 경계(1Hz)와 탐색·복귀 시에만 DOM을 직접 갱신한다.
  useEffect(
    () =>
      clock.subscribeSecond((ms) => {
        if (scrubRef.current !== null) return;
        if (rangeRef.current) rangeRef.current.value = String(Math.round(ms));
        const sec = Math.floor(ms / 1000);
        if (sec !== shownSecRef.current) {
          shownSecRef.current = sec;
          writeTimeText(sec, durationMs);
        }
      }),
    [clock, durationMs, writeTimeText],
  );

  const commitScrub = useCallback(() => {
    if (scrubRef.current === null) return;
    const target = scrubRef.current;
    scrubRef.current = null;
    setScrubbing(false);
    seek(target);
  }, [seek]);

  /** 제스처 취소(pointercancel·캡처 상실) 시 탐색을 확정하지 않고 현재 실제 재생 위치로 막대를 되돌린다. */
  const cancelScrub = useCallback(() => {
    if (scrubRef.current === null) return;
    scrubRef.current = null;
    setScrubbing(false);
    paintScrub(clock.readMs());
  }, [clock, paintScrub]);

  const formatSeekTip = useCallback((ratio: number) => formatTime(ratio * durationMs), [durationMs]);

  return (
    <div ref={progressRef} className={styles.progress} data-compact={compact || undefined} data-no-sheet-drag="">
      <Slider
        fillRef={seekFillRef}
        playing={active && advancing}
        ref={rangeRef}
        tip={formatSeekTip}
        min={0}
        max={durationMs || 1}
        step={100}
        defaultValue={0}
        aria-label="재생 위치"
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          scrubRef.current = Number(event.currentTarget.value);
          setScrubbing(true);
        }}
        onChange={(event) => {
          const ms = Number(event.currentTarget.value);
          if (scrubRef.current === null) {
            // 키보드로 옮긴 경우는 바로 이동한다.
            seek(ms);
            return;
          }
          scrubRef.current = ms;
          paintScrub(ms);
        }}
        onPointerUp={commitScrub}
        onPointerCancel={cancelScrub}
        onLostPointerCapture={cancelScrub}
      />
      {!compact ? (
        <div className={styles.times} data-full-only="">
          <span ref={elapsedRef} />
          <span ref={remainingRef} />
        </div>
      ) : null}
    </div>
  );
});

/**
 * 반복 버튼: 끔 → 전체 반복 → 한 곡 반복으로 돈다. 미니 플레이어도 이것을 쓰고, 크기는 쓰는 쪽이 className으로 정한다.
 * 켜졌는지는 aria-pressed로 알리니 모양도 그것으로 가른다.
 */
export const RepeatButton = memo(function RepeatButton({
  className,
  fullOnly = false,
}: {
  className: string;
  fullOnly?: boolean;
}) {
  const { repeat } = useQueue();
  const { cycleRepeat } = useNowPlaying();
  return (
    <button
      type="button"
      className={className}
      data-full-only={fullOnly ? "" : undefined}
      aria-label={REPEAT_LABELS[repeat]}
      aria-pressed={repeat !== "off"}
      data-tooltip=""
      data-shortcut="R"
      onClick={cycleRepeat}
    >
      <IconSwap active={repeat === "one"} on={<RepeatOneIcon />} off={<RepeatIcon />} />
    </button>
  );
});

type VolumeControlProps = { player: Player; className?: string };

function areVolumePropsEqual(prev: VolumeControlProps, next: VolumeControlProps): boolean {
  return (
    prev.className === next.className &&
    prev.player.volume === next.player.volume &&
    prev.player.muted === next.player.muted &&
    prev.player.readSound === next.player.readSound &&
    prev.player.setVolume === next.player.setVolume &&
    prev.player.toggleMute === next.player.toggleMute
  );
}

/** 음소거 버튼과 음량 막대. 음소거 고스트 막대·휠 ±5% 조절·부드러운 채움 전환을 함께 제공한다. */
export const VolumeControl = memo(function VolumeControl({ player, className }: VolumeControlProps) {
  const { volume, muted, readSound, setVolume, toggleMute } = player;
  const shown = muted ? 0 : volume;
  const wrapRef = useRef<HTMLDivElement>(null);
  const [scrubbing, setScrubbing] = useState(false);

  useEffect(() => {
    const target = wrapRef.current;
    if (!target) return;
    const onWheel = (event: WheelEvent) => {
      if (event.deltaY === 0) return;
      event.preventDefault();
      event.stopPropagation();
      const { volume: current, muted: isMuted } = readSound();
      const base = isMuted ? 0 : current;
      const next = Math.min(100, Math.max(0, base + (event.deltaY < 0 ? VOL_STEP : -VOL_STEP)));
      if (next !== base || (isMuted && next > 0)) setVolume(next);
    };
    target.addEventListener("wheel", onWheel, { passive: false });
    return () => target.removeEventListener("wheel", onWheel);
  }, [readSound, setVolume]);

  return (
    <div ref={wrapRef} className={className}>
      <button
        type="button"
        className={`${button.icon} ${button.muted} ${styles.mute}`}
        aria-label={muted ? "음소거 해제" : "음소거"}
        aria-pressed={muted}
        data-tooltip=""
        data-shortcut="M"
        onClick={toggleMute}
      >
        <IconSwapGroup current={muted || volume === 0 ? "off" : volume < 50 ? "low" : "high"} items={VOLUME_ICONS} />
      </button>
      <Slider
        ratio={shown / 100}
        ghostRatio={volume / 100}
        muted={muted && volume > 0}
        smoothFill
        scrubbing={scrubbing}
        tip={formatVolumeTip}
        min={0}
        max={100}
        value={shown}
        aria-label="볼륨"
        aria-valuetext={muted ? "음소거" : `${shown}%`}
        onPointerDown={(event) => {
          if (event.button === 0) setScrubbing(true);
        }}
        onPointerUp={() => setScrubbing(false)}
        onPointerCancel={() => setScrubbing(false)}
        onLostPointerCapture={() => setScrubbing(false)}
        onChange={(event) => setVolume(Number(event.currentTarget.value))}
      />
    </div>
  );
}, areVolumePropsEqual);

type SliderProps = ComponentProps<"input"> & {
  /** 막대 위 한 점(0 왼쪽 끝 ~ 1 오른쪽 끝)의 값을 말풍선에 적을 글자로 바꾼다. */
  tip: (ratio: number) => string;
  /** 채운 비율(0~1). 넘기지 않으면 부르는 쪽이 fillRef의 scaleX를 120fps+로 직접 고친다. */
  ratio?: number;
  /** 음소거 시 저장된 음량 위치를 은은히 비추는 고스트 막대 비율(0~1). */
  ghostRatio?: number;
  muted?: boolean;
  /** 음소거 전환·휠 조절 시 채움 막대가 부드럽게 미끄러질지 여부(끄는 중에는 즉시 반응). */
  smoothFill?: boolean;
  scrubbing?: boolean;
  fillRef?: Ref<HTMLDivElement>;
  /** 재생 중 채움이 120fps+로 움직이고 있는지(GPU 합성기 승격 힌트). */
  playing?: boolean;
};

/**
 * 막대(재생 위치, 음량). 모양은 따로 그리고, 그 위에 투명하게 겹친 range 입력이 조작을 받는다(나머지 속성은 그 입력에 넘긴다).
 * 손잡이는 없다. 마우스를 올리거나 끄는 동안 막대가 굵어지고(CSS), 가리키는 곳의 값(시간, 음량)을 막대 위 말풍선으로 보인다.
 * 말풍선은 버튼 말풍선처럼 popover로 띄워, 둘레의 무엇에도 가리거나 잘리지 않는다.
 * 포인터 이동 시 위치·글자를 말풍선 DOM ref에 직접 써 120Hz+ 호버·스크럽 중 React 재렌더를 일으키지 않는다.
 */
function Slider({ tip, ratio, ghostRatio, muted, smoothFill, scrubbing, fillRef, playing, ...input }: SliderProps) {
  const tipRef = useRef<HTMLSpanElement>(null);
  const lastRatioRef = useRef<number | null>(null);
  const tipFnRef = useRef(tip);

  useLayoutEffect(() => {
    tipFnRef.current = tip;
    const element = tipRef.current;
    if (!element || !element.matches(":popover-open")) return;
    if (input.disabled) {
      element.hidePopover();
      return;
    }
    if (lastRatioRef.current !== null) {
      const nextText = tip(lastRatioRef.current);
      if (element.textContent !== nextText) element.textContent = nextText;
    }
  }, [tip, input.disabled]);

  const aim = (event: PointerEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const at = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
    lastRatioRef.current = at;
    const element = tipRef.current;
    if (!element) return;
    element.style.left = `${rect.left + at * rect.width}px`;
    element.style.top = `${rect.top}px`;
    const nextText = tipFnRef.current(at);
    if (element.textContent !== nextText) element.textContent = nextText;
    if (!input.disabled && !element.matches(":popover-open")) element.showPopover();
  };

  const hideTip = () => {
    const element = tipRef.current;
    if (element?.matches(":popover-open")) element.hidePopover();
  };

  const sliderStyle = useMemo<CSSProperties | undefined>(
    () =>
      ratio !== undefined || ghostRatio !== undefined
        ? ({
            ...(ratio !== undefined ? { "--ratio": ratio } : null),
            ...(ghostRatio !== undefined ? { "--ghost-ratio": ghostRatio } : null),
          } as CSSProperties)
        : undefined,
    [ratio, ghostRatio],
  );

  return (
    <div
      className={styles.slider}
      data-playing={playing || undefined}
      data-muted={muted || undefined}
      data-smooth={smoothFill || undefined}
      data-scrubbing={scrubbing || undefined}
      style={sliderStyle}
      onPointerDown={(event) => {
        // 끄는 동안에는 포인터가 막대를 벗어나도 입력이 계속 받는다. 놓을 때까지 떠난 것으로 치지 않아 말풍선도 남는다.
        if (event.button === 0 && event.target instanceof HTMLInputElement) event.target.setPointerCapture(event.pointerId);
        aim(event);
      }}
      onPointerMove={aim}
      onPointerCancel={hideTip}
      onPointerLeave={hideTip}
    >
      <div className={styles.track} aria-hidden="true">
        {ghostRatio !== undefined ? <div className={styles.ghost} /> : null}
        <div ref={fillRef} className={styles.fill} />
      </div>
      <input type="range" className={styles.range} {...input} />
      <span
        ref={tipRef}
        popover="manual"
        className={`${tooltip.tooltip} ${styles.tip}`}
        data-side="above"
        aria-hidden="true"
      />
    </div>
  );
}
