import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent,
} from "react";
import button from "@/components/Button.module.css";
import {
  DiscIcon,
  ExitMiniPlayerIcon,
  NextIcon,
  PreviousIcon,
  QueueIcon,
} from "@/components/icons";
import { PlaybackButton } from "@/components/player/PlaybackButton";
import {
  MiniNowLine,
  MiniPillProgress,
  MiniPillVolumeButton,
  SEEK_STEP_MS,
  useMiniPillControls,
  VOL_STEP,
} from "@/components/player/MiniPillShared";
import pillStyles from "@/components/player/MiniPillProgress.module.css";
import { useAlbumColors } from "@/components/player/useAlbumColors";
import { usePlaybackClock } from "@/components/player/usePlaybackClock";
import { useReducedMotion } from "@/lib/motion";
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

export type MiniRevealPhase = "prewarm" | "primed" | "shown" | "exiting";

type MiniReadyStatus = {
  nativeBlur: boolean;
  reducedMotion: boolean;
};

type MiniRevealPayload = {
  reducedMotion?: boolean;
} | null;

type MiniPreparePayload = {
  reducedMotion?: boolean;
  seq?: number;
} | null;

const THUMB_PREWARM_CAP_MS = 120;

/**
 * 미니 플레이어 창 진입·퇴장 단계 전이 규칙(순수 함수):
 * - `prewarm`(DWMWA_CLOAK=TRUE, opacity: 1)에서 GPU 레이어를 미리 래스터화한 뒤,
 *   일반 모션이면 `primed`(opacity: 0)로 커밋하고, 감소 모션이면 바로 `shown`(opacity: 1)을 유지한다.
 * - `exiting` 진입 후에는 어떤 지연 콜백도 `shown`이나 `commit`으로 되돌릴 수 없다.
 */
export function nextMiniPhaseAfterPrewarm(reducedMotion: boolean): MiniRevealPhase {
  return reducedMotion ? "shown" : "primed";
}

export function canCommitMiniBackdrop(phase: MiniRevealPhase, exiting: boolean): boolean {
  return !exiting && phase === "shown";
}

/**
 * 항상 모든 창 위에 떠 있는 투명 알약 데스크톱 미니 플레이어(`mini.html`, 고정 높이 156px).
 * - 좌우 끝 리사이즈 핸들(360~720px)로 알약과 귀속 재생목록 창(`mini-queue.html`)의 폭을 원자적으로 함께 조절한다.
 * - 재생목록 버튼(또는 Q)을 누르면 별도 소유 창(`mini-queue.html`)이 화면 여유 공간에 따라 알약 위/아래로 열린다.
 * - 위쪽(`side === "up"`)으로 열려 있는 동안은 상단 재생바·볼륨바를 알약 안으로 접어 위 창 진입 경로를 방해하지 않는다.
 * - 호버 시 위로 튀어오르는 재생바·모핑 볼륨바, 실시간 싱크 가사, 드래그 이동·더블클릭 복귀를 지원한다.
 */
export function MiniApp() {
  const { track, title, artist, lines, alone, hasNext, player, previous, next, exitMini, refresh } =
    useMiniPlayerState("player");
  const { advancing, clockVersion, volume, muted, readMs, togglePlay, seek, toggleMute } = player;
  const clock = usePlaybackClock(readMs, advancing && track !== null, clockVersion);
  const colors = useAlbumColors(track?.videoId ?? "");

  const [phase, setPhase] = useState<MiniRevealPhase>(() =>
    typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window) ? "shown" : "prewarm",
  );
  const [blurLive, setBlurLive] = useState(false);
  const [reducedMotion, setReducedMotion] = useState(false);
  const reducedTitle = useReducedMotion();
  const [queueOpen, setQueueOpen] = useState(false);
  const [queueSide, setQueueSide] = useState<MiniQueueSide>("down");

  const pillRef = useRef<HTMLDivElement>(null);
  const thumbRef = useRef<HTMLImageElement>(null);
  const controlsRef = useRef<HTMLSpanElement>(null);
  const refreshRef = useRef(refresh);
  const queueOpRef = useRef(0);
  const queueOpenRef = useRef(false);
  const lastDownRef = useRef({ at: 0, x: 0, y: 0 });
  useLayoutEffect(() => {
    refreshRef.current = refresh;
  });

  const hasTrack = track !== null;
  const queueAbove = queueOpen && queueSide === "up";
  const pill = useMiniPillControls({
    pillRef,
    controlsRef,
    player,
    enabled: hasTrack,
    suppressed: queueAbove,
    wheelScope: "pill",
  });
  const { stepVolume, flashWheelTip } = pill;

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
    let stopPrepare: (() => void) | null = null;
    let stopReveal: (() => void) | null = null;
    let stopExit: (() => void) | null = null;
    let stopQueueState: (() => void) | null = null;
    let cycleId = 0;
    let lastPrepareSeq = -1;
    let prepared = false;
    let revealQueued = false;
    let revealStarted = false;
    let revealReduced = false;
    let exiting = false;
    let currentPhase: MiniRevealPhase = "__TAURI_INTERNALS__" in window ? "prewarm" : "shown";
    const pendingRafs = new Set<number>();
    const pendingTimers = new Set<number>();

    const cancelPendingFramesAndTimers = () => {
      for (const id of pendingRafs) {
        window.cancelAnimationFrame(id);
      }
      pendingRafs.clear();
      for (const id of pendingTimers) {
        window.clearTimeout(id);
      }
      pendingTimers.clear();
    };

    const waitFrames = (count: number, myCycle: number): Promise<boolean> =>
      new Promise((resolve) => {
        let remaining = count;
        const step = () => {
          if (!live || exiting || myCycle !== cycleId) {
            resolve(false);
            return;
          }
          if (remaining <= 0) {
            resolve(true);
            return;
          }
          remaining -= 1;
          const id = window.requestAnimationFrame(() => {
            pendingRafs.delete(id);
            step();
          });
          pendingRafs.add(id);
        };
        step();
      });

    const waitThumbReady = (img: HTMLImageElement | null, maxMs: number): Promise<void> => {
      if (!img) return Promise.resolve();
      return new Promise((resolve) => {
        let settled = false;
        const done = () => {
          if (settled) return;
          settled = true;
          window.clearTimeout(timer);
          pendingTimers.delete(timer);
          resolve();
        };
        const timer = window.setTimeout(done, maxMs);
        pendingTimers.add(timer);
        if (typeof img.decode === "function") {
          void img.decode().then(done, done);
        } else if (img.complete) {
          done();
        } else {
          img.addEventListener("load", done, { once: true });
          img.addEventListener("error", done, { once: true });
        }
      });
    };

    const applyStatus = (status: MiniReadyStatus | undefined | null) => {
      if (!live || !status) return;
      document.documentElement.toggleAttribute("data-native-blur", Boolean(status.nativeBlur));
      if (status.reducedMotion) {
        revealReduced = true;
        setReducedMotion(true);
      }
    };

    const transitionTo = (next: MiniRevealPhase) => {
      currentPhase = next;
      setPhase(next);
    };

    // Uncloak 이후 CSS `.shell`(이미 GPU 타일이 래스터화된 레이어)을 고불투명 유리(0.94)로 먼저
    // `opacity: 0 → 1` 페이드인하고, 최소 2×rAF 뒤 `commit: true`로 WinRT 가우시안 블러를 점화하면서
    // `data-blur-live`로 0.94 → 0.66 알파 핸드오프를 동기화해 빈 블러·투명 구멍을 모두 차단한다.
    const beginRevealFadeIn = async (payloadReduced: boolean, myCycle: number) => {
      if (!live || exiting || revealStarted || myCycle !== cycleId) return;
      revealStarted = true;
      const effectiveReduced = payloadReduced || revealReduced || prefersReducedMotion();
      if (effectiveReduced) {
        setReducedMotion(true);
        setBlurLive(true);
        transitionTo("shown");
        const ok = await waitFrames(2, myCycle);
        if (!ok || myCycle !== cycleId || !canCommitMiniBackdrop(currentPhase, exiting)) return;
        const status = await invoke<MiniReadyStatus>("mini_ready", {
          commit: true,
          reducedMotion: true,
        }).catch(() => null);
        if (myCycle === cycleId) applyStatus(status);
        return;
      }

      if (currentPhase === "prewarm") {
        transitionTo("primed");
        if (!(await waitFrames(1, myCycle))) return;
      }

      if (currentPhase !== "shown") {
        transitionTo("shown");
      }
      if (!(await waitFrames(2, myCycle))) return;
      if (myCycle !== cycleId || !canCommitMiniBackdrop(currentPhase, exiting)) return;
      const status = await invoke<MiniReadyStatus>("mini_ready", {
        commit: true,
        reducedMotion: false,
      }).catch(() => null);
      if (myCycle !== cycleId || !canCommitMiniBackdrop(currentPhase, exiting)) return;
      applyStatus(status);
      setBlurLive(true);
    };

    const runPrepareCycle = async (initialReduced: boolean, isReentry: boolean) => {
      const myCycle = ++cycleId;
      cancelPendingFramesAndTimers();
      exiting = false;
      prepared = false;
      revealQueued = false;
      revealStarted = false;
      revealReduced = initialReduced;
      setBlurLive(false);
      setReducedMotion(initialReduced);
      if (isReentry) {
        queueOpRef.current += 1;
        queueOpenRef.current = false;
        setQueueOpen(false);
        refreshRef.current();
        transitionTo("prewarm");
      }

      if (!("__TAURI_INTERNALS__" in window)) {
        prepared = true;
        transitionTo("shown");
        return;
      }

      // 1. 첫 rAF는 Rust가 `DWMWA_CLOAK=TRUE` + `SW_SHOWNOACTIVATE`를 끝낸 뒤(또는 재진입 refresh 반영 뒤)
      //    도착하므로, probe 시점에 `nativeBlur`와 OS `reducedMotion`이 정확히 일치한다.
      if (!(await waitFrames(1, myCycle))) return;
      const probed = await invoke<MiniReadyStatus>("mini_ready", { probe: true }).catch(() => null);
      if (myCycle !== cycleId || !live || exiting) return;
      applyStatus(probed);

      // 2. DWMWA_CLOAK=TRUE(화면 완전 비가시) 상태에서 폰트·앨범아트를 준비하고
      //    `.shell`(opacity: 1)을 2×rAF 동안 실제 GPU 레이어에 사전 래스터화한다.
      await Promise.all([document.fonts.ready, waitThumbReady(thumbRef.current, THUMB_PREWARM_CAP_MS)]);
      if (!(await waitFrames(2, myCycle))) return;

      const effectiveReduced = Boolean(probed?.reducedMotion) || revealReduced || prefersReducedMotion();
      if (effectiveReduced) {
        setReducedMotion(true);
      }

      // 3. 일반 모션이면 클로킹 상태에서 `primed`(opacity: 0)로 2×rAF 커밋해 uncloak 시
      //    잔상 없는 투명 시작 프레임(GPU 타일은 will-change: opacity로 VRAM 유지)을 보장한다.
      const skipPrime = effectiveReduced || revealQueued;
      const primedPhase = nextMiniPhaseAfterPrewarm(skipPrime);
      transitionTo(primedPhase);
      if (!(await waitFrames(2, myCycle))) return;

      prepared = true;
      const readyStatus = await invoke<MiniReadyStatus>("mini_ready", {
        reducedMotion: effectiveReduced,
      }).catch(() => {
        if (live && !exiting && myCycle === cycleId) transitionTo("shown");
        return null;
      });
      if (myCycle !== cycleId || !live || exiting) return;
      applyStatus(readyStatus);

      if (revealQueued && !exiting && !revealStarted) {
        void beginRevealFadeIn(effectiveReduced || revealReduced, myCycle);
      }
    };

    const prepareReady = listen<MiniPreparePayload>("mini:prepare", (event) => {
      if (!live) return;
      const seq = event.payload?.seq;
      if (typeof seq === "number" && seq === lastPrepareSeq) return;
      if (typeof seq === "number") lastPrepareSeq = seq;
      void runPrepareCycle(Boolean(event.payload?.reducedMotion), true);
    }).then(
      (unlisten) => {
        if (live) stopPrepare = unlisten;
        else unlisten();
      },
      () => {},
    );

    const revealReady = listen<MiniRevealPayload>("mini:reveal", (event) => {
      if (!live || exiting) return;
      const payloadReduced = Boolean(event.payload?.reducedMotion);
      if (payloadReduced) {
        revealReduced = true;
        setReducedMotion(true);
      }
      if (prepared) {
        void beginRevealFadeIn(payloadReduced, cycleId);
      } else {
        revealQueued = true;
      }
    }).then(
      (unlisten) => {
        if (live) stopReveal = unlisten;
        else unlisten();
      },
      () => {},
    );

    const exitReady = listen("mini:exit", () => {
      if (!live) return;
      cycleId += 1;
      exiting = true;
      cancelPendingFramesAndTimers();
      setBlurLive(false);
      queueOpRef.current += 1;
      queueOpenRef.current = false;
      setQueueOpen(false);
      transitionTo("exiting");
    }).then(
      (unlisten) => {
        if (live) stopExit = unlisten;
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

    void (async () => {
      await Promise.all([prepareReady, revealReady, exitReady]);
      if (!live || exiting || cycleId > 0) return;
      await runPrepareCycle(false, false);
    })();

    return () => {
      live = false;
      cancelPendingFramesAndTimers();
      stopPrepare?.();
      stopReveal?.();
      stopExit?.();
      stopQueueState?.();
    };
  }, []);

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

  const navStateRef = useRef({ hasTrack, alone, hasNext });
  useLayoutEffect(() => {
    navStateRef.current = { hasTrack, alone, hasNext };
  });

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
      if (event.target instanceof HTMLInputElement || (event.code === "Space" && event.target instanceof HTMLButtonElement)) return;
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

  return (
    <div
      className={styles.stage}
      style={stageStyle}
      data-surface=""
      data-phase={phase}
      data-shown={phase === "shown" || undefined}
      data-blur-live={blurLive || undefined}
      data-reduced-motion={reducedMotion || undefined}
      data-queue-above={queueAbove || undefined}
    >
      <div className={styles.shell}>
        <div className={styles.pillSurface}>
          <div className={`${styles.resizeHandle} ${styles.resizeLeft}`} onPointerDown={onResizeLeft} />
          <div className={`${styles.resizeHandle} ${styles.resizeRight}`} onPointerDown={onResizeRight} />
        </div>

        <div
          ref={pillRef}
          className={`${styles.pill} ${pillStyles.pillHost}`}
          role="region"
          aria-label="미니 플레이어"
          data-volume-mode={pill.volumeMode || undefined}
          data-queue-above={queueAbove || undefined}
          data-bar-suppressed={queueAbove || undefined}
          {...pill.pillHandlers}
        >
          {track ? (
            <MiniPillProgress
              {...pill.progressProps}
              volHitClassName={styles.volHitHide}
              player={player}
              clock={clock}
            />
          ) : null}

          <div
            className={styles.dragSurface}
            data-marquee-trigger={phase === "shown" ? "" : undefined}
            title={track && (reducedTitle || reducedMotion) ? title : undefined}
            onPointerDown={onDragPointerDown}
          />

          {track ? (
            <img
              ref={thumbRef}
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
            <MiniNowLine reveal="self" title={title} artist={artist} lines={lines} clock={clock} error={player.error} />
          ) : (
            <span className={pillStyles.text}>
              <span className={pillStyles.primary}>재생 중인 곡이 없습니다</span>
            </span>
          )}

          {track ? (
            <span
              className={styles.inlineVolBadge}
              data-visible={(queueAbove && pill.wheelTip) || undefined}
              aria-hidden="true"
            >
              {muted ? "음소거" : `${volume}%`}
            </span>
          ) : null}

          <span ref={controlsRef} className={pillStyles.controls}>
            {track ? (
              <>
                <MiniPillVolumeButton {...pill.volumeButtonProps} wrapClassName={styles.volWrapHide} />
                <button
                  type="button"
                  className={`${button.icon} ${pillStyles.button} ${pillStyles.previous} ${styles.previous}`}
                  aria-label="이전 곡"
                  aria-disabled={alone || undefined}
                  onClick={() => {
                    if (!alone) previous();
                  }}
                >
                  <PreviousIcon />
                </button>
                <PlaybackButton player={player} className={`${pillStyles.button} ${pillStyles.play}`} nativeTooltip />
                <button
                  type="button"
                  className={`${button.icon} ${pillStyles.button} ${pillStyles.next}`}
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
                  className={`${button.icon} ${button.muted} ${pillStyles.button} ${styles.queueBtn}`}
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
              className={`${button.icon} ${button.muted} ${pillStyles.button} ${styles.restore}`}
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
