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
import { useAlbumColors } from "@/components/player/useAlbumColors";
import { ToastLayer } from "@/components/Toast";
import {
  MINI_QUEUE_STATE_EVENT,
  prefersReducedMotion,
  type MiniQueueEvent,
  type MiniQueueSide,
  type MiniQueueState,
} from "./miniQueue";
import styles from "./MiniQueue.module.css";
import { QueueList } from "./QueueList";
import { useMiniPlayerState } from "./useMiniPlayerState";

const QUEUE_CLOSE_FALLBACK_MS = 220;
const VOL_STEP = 5;
const SEEK_STEP_MS = 5000;

/**
 * 미니 플레이어에 귀속되어 화면 위/아래로 적응형 배치되는 독립 투명 플로팅 재생목록 창(mini-queue.html).
 * - `mini:queueState` 이벤트를 받아 `data-side="up" | "down"`에 맞춘 진입/퇴장 애니메이션을 WinRT Composition 백드롭과 동기화한다.
 * - 좌우 리사이즈 핸들(`mini_start_resize`), 키보드 단축키(Escape/Q 닫기, Space/화살표/M), 우클릭 차단을 제공한다.
 */
export function MiniQueueApp() {
  const { track, tracks, currentIndex, upcoming, alone, hasNext, player, previous, next, jumpTo, exitMini, refresh } =
    useMiniPlayerState("queue");
  const { playing, readMs, readSound, togglePlay, seek, setVolume, toggleMute } = player;
  const colors = useAlbumColors(track?.videoId ?? "");

  const [mounted, setMounted] = useState(false);
  const [logicalOpen, setLogicalOpen] = useState(false);
  const [panelOpen, setPanelOpen] = useState(false);
  const [blurLive, setBlurLive] = useState(false);
  const [side, setSide] = useState<MiniQueueSide>("down");

  const panelRef = useRef<HTMLElement>(null);
  const opRef = useRef(0);
  const mountedRef = useRef(false);
  const isOpenRef = useRef(false);
  const panelOpenRef = useRef(false);
  const raf1Ref = useRef(0);
  const raf2Ref = useRef(0);
  const closeTimerRef = useRef<number | undefined>(undefined);
  const closeCleanupRef = useRef<(() => void) | null>(null);

  const hasTrack = track !== null;
  const navStateRef = useRef({ hasTrack, alone, hasNext });
  useLayoutEffect(() => {
    navStateRef.current = { hasTrack, alone, hasNext };
  });

  // 재생목록 창 전역에서도 브라우저 기본 우클릭 컨텍스트 메뉴를 차단한다(WebView2 설정과 이중 방어).
  useEffect(() => {
    const blockContextMenu = (event: globalThis.MouseEvent) => {
      event.preventDefault();
    };
    window.addEventListener("contextmenu", blockContextMenu, { capture: true });
    return () => window.removeEventListener("contextmenu", blockContextMenu, { capture: true });
  }, []);

  const clearPendingMotion = useCallback(() => {
    if (raf1Ref.current) {
      window.cancelAnimationFrame(raf1Ref.current);
      raf1Ref.current = 0;
    }
    if (raf2Ref.current) {
      window.cancelAnimationFrame(raf2Ref.current);
      raf2Ref.current = 0;
    }
    window.clearTimeout(closeTimerRef.current);
    closeTimerRef.current = undefined;
    closeCleanupRef.current?.();
    closeCleanupRef.current = null;
  }, []);

  const runClose = useCallback(
    (reduced: boolean, triggerAnimateOnly: boolean) => {
      if (!isOpenRef.current && !mountedRef.current) return;
      const wasVisuallyOpen = panelOpenRef.current;
      const op = ++opRef.current;
      isOpenRef.current = false;
      panelOpenRef.current = false;
      clearPendingMotion();
      setLogicalOpen(false);
      setPanelOpen(false);
      setBlurLive(false);

      const effectiveReduced = reduced || prefersReducedMotion();
      const finish = () => {
        if (op !== opRef.current) return;
        clearPendingMotion();
        void invoke<MiniQueueState>("mini_set_queue_open", { open: false, reducedMotion: effectiveReduced })
          .then((state) => {
            if (op === opRef.current && !state.open) {
              mountedRef.current = false;
              setMounted(false);
            }
          })
          .catch(() => {
            if (op === opRef.current) {
              mountedRef.current = false;
              setMounted(false);
            }
          });
      };

      if (effectiveReduced || !wasVisuallyOpen) {
        if (triggerAnimateOnly) {
          void invoke("mini_set_queue_open", {
            open: false,
            animateOnly: true,
            reducedMotion: effectiveReduced,
          })
            .catch(() => {})
            .finally(finish);
        } else {
          finish();
        }
        return;
      }

      if (triggerAnimateOnly) {
        void invoke("mini_set_queue_open", {
          open: false,
          animateOnly: true,
          reducedMotion: false,
        }).catch(() => {});
      }

      const panel = panelRef.current;
      if (panel) {
        const onTransitionEnd = (event: TransitionEvent) => {
          if (event.target !== panel || event.propertyName !== "transform") return;
          finish();
        };
        panel.addEventListener("transitionend", onTransitionEnd);
        closeCleanupRef.current = () => {
          panel.removeEventListener("transitionend", onTransitionEnd);
        };
      }
      closeTimerRef.current = window.setTimeout(finish, QUEUE_CLOSE_FALLBACK_MS);
    },
    [clearPendingMotion],
  );

  const handleQueueState = useCallback(
    (payload: MiniQueueEvent) => {
      setSide(payload.side);
      if (payload.open) {
        // 이미 열린 상태에서 드래그로 위/아래 방향만 바뀐 경우: 다시 닫았다 열지 않고 data-side만 갱신한다.
        if (isOpenRef.current) return;

        const op = ++opRef.current;
        clearPendingMotion();
        isOpenRef.current = true;
        mountedRef.current = true;
        setMounted(true);
        setLogicalOpen(true);
        refresh();

        const effectiveReduced = payload.reducedMotion || prefersReducedMotion();
        if (effectiveReduced) {
          panelOpenRef.current = true;
          setPanelOpen(true);
          setBlurLive(false);
          void invoke<MiniQueueState>("mini_set_queue_open", {
            open: true,
            animateOnly: true,
            reducedMotion: true,
          }).then(
            (state) => {
              if (op === opRef.current && state.open) {
                setBlurLive(true);
              }
            },
            () => {},
          );
          return;
        }

        panelOpenRef.current = false;
        setPanelOpen(false);
        setBlurLive(false);
        raf1Ref.current = window.requestAnimationFrame(() => {
          raf1Ref.current = 0;
          if (op !== opRef.current) return;
          raf2Ref.current = window.requestAnimationFrame(() => {
            raf2Ref.current = 0;
            if (op !== opRef.current) return;
            panelOpenRef.current = true;
            setPanelOpen(true);
            void invoke<MiniQueueState>("mini_set_queue_open", {
              open: true,
              animateOnly: true,
              reducedMotion: false,
            }).then(
              (state) => {
                if (op === opRef.current && state.open) {
                  setBlurLive(true);
                }
              },
              () => {},
            );
          });
        });
      } else if (isOpenRef.current) {
        runClose(payload.reducedMotion, false);
      }
    },
    [clearPendingMotion, runClose, refresh],
  );

  useEffect(() => {
    let live = true;
    let stopQueueState: (() => void) | null = null;

    const listenerReady = listen<MiniQueueEvent>(MINI_QUEUE_STATE_EVENT, (event) => {
      if (live) handleQueueState(event.payload);
    }).then(
      (unlisten) => {
        if (live) stopQueueState = unlisten;
        else unlisten();
      },
      () => {},
    );

    void Promise.all([listenerReady, document.fonts.ready]).then(() => {
      if (!live) return;
      void invoke("mini_queue_ready").catch(() => {});
    });

    return () => {
      live = false;
      stopQueueState?.();
      clearPendingMotion();
    };
  }, [handleQueueState, clearPendingMotion]);

  const closeQueue = useCallback(() => {
    if (!isOpenRef.current) return;
    runClose(prefersReducedMotion(), true);
  }, [runClose]);

  const stepVolume = useCallback(
    (delta: number) => {
      const { volume: current, muted: isMuted } = readSound();
      const base = isMuted ? 0 : current;
      const nextVol = Math.min(100, Math.max(0, base + delta));
      if (nextVol !== base || (isMuted && nextVol > 0)) setVolume(nextVol);
    },
    [readSound, setVolume],
  );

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
        closeQueue();
        return;
      }
      if (!event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey && event.code === "KeyQ") {
        event.preventDefault();
        closeQueue();
        return;
      }
      const { hasTrack: activeTrack, alone: isAlone, hasNext: canNext } = navStateRef.current;
      if (!activeTrack) return;
      if (event.target instanceof HTMLInputElement) return;
      if (!event.ctrlKey && !event.altKey && !event.metaKey) {
        if (event.code === "Space") {
          event.preventDefault();
          togglePlay();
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
  }, [closeQueue, togglePlay, next, previous, toggleMute, seek, readMs, stepVolume, exitMini]);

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
    <div className={styles.stage} style={stageStyle} data-surface="">
      {mounted ? (
        <section
          ref={panelRef}
          className={styles.queuePanel}
          aria-label="현재 재생목록"
          data-side={side}
          data-open={panelOpen || undefined}
          data-blur-live={blurLive || undefined}
          inert={!panelOpen}
        >
          <div className={`${styles.resizeHandle} ${styles.resizeLeft}`} onPointerDown={onResizeLeft} />
          <div className={`${styles.resizeHandle} ${styles.resizeRight}`} onPointerDown={onResizeRight} />
          <div className={styles.queueClip}>
            <QueueList
              tracks={tracks}
              currentIndex={currentIndex}
              upcoming={upcoming}
              playing={playing && logicalOpen}
              open={logicalOpen}
              onSelect={jumpTo}
            />
          </div>
        </section>
      ) : null}
      <ToastLayer />
    </div>
  );
}
