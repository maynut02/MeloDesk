import {
  lazy,
  memo,
  Suspense,
  useCallback,
  useRef,
  useState,
  type PointerEvent,
  type RefObject,
} from "react";
import { InfoIcon, NextIcon, PauseIcon, PlayIcon, PreviousIcon, QueueIcon } from "@/components/icons";
import button from "@/components/Button.module.css";
import { IconSwap } from "@/components/IconSwap";
import { useSidePanel } from "@/lib/settings";
import { useDockable } from "@/lib/sidePanels";
import type { LyricLine, Song } from "@/lib/song";
import { smallThumbnailUrl } from "@/lib/youtube";
import type { Clock } from "./usePlaybackClock";
import { RepeatButton } from "./Transport";
import { useTrackSkip } from "./useTrackSkip";
import type { Player } from "./usePlayer";
import { useDialogMounted } from "./useSongWhileOpen";
import {
  MiniNowLine,
  MiniPillProgress,
  MiniPillVolumeButton,
  useMiniPillControls,
} from "./MiniPillShared";
import pillStyles from "./MiniPillProgress.module.css";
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

/** 재생에 맞출 줄이 없는 곡(시각 없는 가사)에 넘기는 빈 목록 */
const NO_LINES: readonly LyricLine[] = [];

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
 * 알약 바탕은 왼쪽부터 재생한 만큼 밝게 차오르고, 마우스를 올리면 알약 위로 재생바가 튀어나와 그것으로 재생 위치를 옮긴다(MiniPillProgress).
 * 음량 버튼에 마우스를 올리면 위의 재생바가 음량 버튼 중심으로 부드럽게 줄어들며 볼륨바로 변신하고, 클릭하면 즉시 음소거를 전환한다.
 * 앨범아트를 누르면 재생 화면을 펼치지 않고 곡 정보 창을 연다.
 */
export const MiniPlayer = memo(function MiniPlayer({ song, player, clock, inert, onExpand, onToggleQueue }: Props) {
  const queueOpen = useSidePanel("queue");
  const dockable = useDockable();
  const { playing, togglePlay } = player;
  const track = useTrackSkip(player);
  const alone = track.count < 2;
  const rootRef = useRef<HTMLDivElement>(null);
  const controlsRef = useRef<HTMLSpanElement>(null);
  const coverRef = useRef<HTMLButtonElement>(null);
  const swipe = useSwipe(rootRef, track.hasPrevious, track.hasNext, track.skip);
  const [infoOpen, setInfoOpen] = useState(false);
  const infoMounted = useDialogMounted(infoOpen);

  const suppressed = swipe.armed !== null;
  const pill = useMiniPillControls({
    pillRef: rootRef,
    controlsRef,
    player,
    enabled: !inert,
    suppressed,
    wheelScope: "volume",
  });

  const handleCloseInfo = useCallback(() => {
    setInfoOpen(false);
    coverRef.current?.focus();
  }, []);

  return (
    <>
      <div
        ref={rootRef}
        className={`${styles.mini} ${pillStyles.pillHost}`}
        data-swipe={swipe.armed ?? undefined}
        data-bar-suppressed={suppressed || undefined}
        data-volume-mode={pill.volumeMode || undefined}
        inert={inert}
        {...pill.pillHandlers}
      >
        <MiniPillProgress
          {...pill.progressProps}
          volHitClassName={styles.volHitHide}
          player={player}
          clock={clock}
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
        <MiniNowLine
          title={song.title}
          artist={song.artist}
          lines={song.lyricsSynced ? song.lines : NO_LINES}
          clock={clock}
        />
        <span ref={controlsRef} className={pillStyles.controls}>
          <MiniPillVolumeButton {...pill.volumeButtonProps} wrapClassName={styles.volWrapHide} />
          <button
            type="button"
            className={`${button.icon} ${pillStyles.button} ${pillStyles.previous} ${styles.previous}`}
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
            className={`${button.icon} ${pillStyles.button} ${pillStyles.play}`}
            aria-label={playing ? "일시정지" : "재생"}
            data-tooltip=""
            data-shortcut="Space"
            onClick={togglePlay}
          >
            <IconSwap active={playing} on={<PauseIcon />} off={<PlayIcon />} />
          </button>
          <button
            type="button"
            className={`${button.icon} ${pillStyles.button} ${pillStyles.next} ${styles.next}`}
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
          <RepeatButton className={`${button.icon} ${pillStyles.button} ${styles.repeat}`} />
          <button
            type="button"
            className={`${button.icon} ${button.muted} ${pillStyles.button} ${styles.queue}`}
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

type Swipe = {
  pointerId: number;
  startX: number;
  startY: number;
  engaged: boolean;
  /** 누른 곳에서 좌우로 움직인 거리(px). 왼쪽이 음수다. */
  dx: number;
};

const SWIPE_SLOP_PX = 6;
const SWIPE_COMMIT_PX = 56;
const SWIPE_FOLLOW = 0.4;
const SWIPE_STIFF = 0.1;
const SWIPE_MAX_PX = 44;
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
  const suppressClickUntilRef = useRef(0);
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
      suppressClickUntilRef.current = 0;
      if (event.button !== 0 || !event.isPrimary) return;
      swipeRef.current = { pointerId: event.pointerId, startX: event.clientX, startY: event.clientY, engaged: false, dx: 0 };
    },
    onPointerMove: (event: PointerEvent<HTMLButtonElement>) => {
      const swipe = swipeRef.current;
      if (!swipe || swipe.pointerId !== event.pointerId) return;
      if (event.pointerType === "mouse" && event.buttons === 0) {
        end(false);
        return;
      }
      const dx = event.clientX - swipe.startX;
      if (!swipe.engaged) {
        const dy = Math.abs(event.clientY - swipe.startY);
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
