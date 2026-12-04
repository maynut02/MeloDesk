import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";

export type Clock = {
  /** 현재 재생 시각(ms)을 즉시 읽는다. */
  readMs(): number;
  /**
   * 정수 초(1Hz) 경계마다, 그리고 탐색·재생/일시정지·곡 변경·창 복귀 시 호출된다.
   * 구독 즉시 현재 시각으로 한 번 호출된다.
   */
  subscribeSecond(listener: (ms: number) => void): () => void;
  /**
   * 동기화 가사의 줄 경계처럼 다음으로 상태가 바뀔 시각(`nextAt(ms)`)에 맞춰 정확히 깨어난다.
   * 구독 즉시, 그리고 탐색·재생/일시정지·곡 변경·창 복귀 시에도 호출된다.
   */
  subscribeCue(nextAt: (ms: number) => number | null, listener: (ms: number) => void): () => void;
  /**
   * 매 화면 프레임(120Hz·144Hz+ rAF)마다 호출된다.
   * 활성 프레임 구독자가 1개 이상일 때만 rAF 루프를 돌린다(평소 0Hz).
   */
  subscribeFrame(listener: (ms: number) => void): () => void;
  /**
   * GPU 합성기 진행 막대(WAAPI) 등을 재동기화해야 할 때(탐색·재생/일시정지·곡 변경·창 복귀·큰 드리프트 보정) 호출된다.
   */
  subscribeSync(listener: (ms: number) => void): () => void;
};

type CueEntry = {
  nextAt: (ms: number) => number | null;
  listener: (ms: number) => void;
  timer: number | undefined;
};

const MAX_TIMER_MS = 60_000;

function createClock(initialReadMs: () => number) {
  let readMs = initialReadMs;
  let active = false;
  let enabled = true;
  let secondTimer: number | undefined;
  let frameId = 0;

  const secondListeners = new Set<(ms: number) => void>();
  const cueEntries = new Set<CueEntry>();
  const frameListeners = new Set<(ms: number) => void>();
  const syncListeners = new Set<(ms: number) => void>();

  const running = () => active && enabled && !document.hidden;
  const safeReadMs = (): number => {
    const raw = readMs();
    return Number.isFinite(raw) ? Math.max(0, raw) : 0;
  };

  const stopSecond = () => {
    if (secondTimer !== undefined) {
      window.clearTimeout(secondTimer);
      secondTimer = undefined;
    }
  };

  const scheduleSecond = () => {
    stopSecond();
    if (!running() || secondListeners.size === 0) return;
    const ms = safeReadMs();
    const delay = Math.max(16, 1000 - (Math.floor(ms) % 1000) + 12);
    if (!Number.isFinite(delay)) return;
    secondTimer = window.setTimeout(() => {
      secondTimer = undefined;
      if (!running()) return;
      const now = safeReadMs();
      for (const listener of secondListeners) listener(now);
      scheduleSecond();
    }, delay);
  };

  const stopCue = (entry: CueEntry) => {
    if (entry.timer !== undefined) {
      window.clearTimeout(entry.timer);
      entry.timer = undefined;
    }
  };

  const scheduleCue = (entry: CueEntry, now: number) => {
    stopCue(entry);
    if (!running()) return;
    const safeNow = Number.isFinite(now) ? Math.max(0, now) : 0;
    const target = entry.nextAt(safeNow);
    if (target === null || !Number.isFinite(target)) return;
    const delay = Math.min(MAX_TIMER_MS, Math.max(4, Math.ceil(target - safeNow) + 4));
    if (!Number.isFinite(delay)) return;
    entry.timer = window.setTimeout(() => {
      entry.timer = undefined;
      if (!running() || !cueEntries.has(entry)) return;
      const current = safeReadMs();
      entry.listener(current);
      scheduleCue(entry, current);
    }, delay);
  };

  const stopFrame = () => {
    if (frameId !== 0) {
      window.cancelAnimationFrame(frameId);
      frameId = 0;
    }
  };

  const tickFrame = () => {
    frameId = 0;
    if (!running() || frameListeners.size === 0) return;
    const now = safeReadMs();
    for (const listener of frameListeners) listener(now);
    if (running() && frameListeners.size > 0) {
      frameId = window.requestAnimationFrame(tickFrame);
    }
  };

  const ensureFrame = () => {
    if (running() && frameListeners.size > 0) {
      if (frameId === 0) frameId = window.requestAnimationFrame(tickFrame);
    } else {
      stopFrame();
    }
  };

  const syncAll = () => {
    if (!enabled) return;
    const now = safeReadMs();
    for (const listener of syncListeners) listener(now);
    for (const listener of secondListeners) listener(now);
    for (const entry of cueEntries) {
      entry.listener(now);
      scheduleCue(entry, now);
    }
    for (const listener of frameListeners) listener(now);
    scheduleSecond();
    ensureFrame();
  };

  const stopAll = () => {
    stopSecond();
    for (const entry of cueEntries) stopCue(entry);
    stopFrame();
  };

  const api: Clock = {
    readMs: safeReadMs,
    subscribeSecond(listener) {
      secondListeners.add(listener);
      listener(safeReadMs());
      scheduleSecond();
      return () => {
        secondListeners.delete(listener);
        if (secondListeners.size === 0) stopSecond();
      };
    },
    subscribeCue(nextAt, listener) {
      const entry: CueEntry = { nextAt, listener, timer: undefined };
      cueEntries.add(entry);
      const now = safeReadMs();
      listener(now);
      scheduleCue(entry, now);
      return () => {
        stopCue(entry);
        cueEntries.delete(entry);
      };
    },
    subscribeFrame(listener) {
      frameListeners.add(listener);
      listener(safeReadMs());
      ensureFrame();
      return () => {
        frameListeners.delete(listener);
        if (frameListeners.size === 0) stopFrame();
      };
    },
    subscribeSync(listener) {
      syncListeners.add(listener);
      listener(safeReadMs());
      return () => {
        syncListeners.delete(listener);
      };
    },
  };

  return {
    api,
    configure(nextReadMs: () => number, nextActive: boolean, nextEnabled: boolean) {
      readMs = nextReadMs;
      active = nextActive;
      enabled = nextEnabled;
      if (!enabled) {
        stopAll();
        return;
      }
      if (running()) syncAll();
      else {
        stopAll();
        if (document.hidden) return;
        const now = safeReadMs();
        for (const listener of syncListeners) listener(now);
        for (const listener of secondListeners) listener(now);
        for (const entry of cueEntries) entry.listener(now);
        for (const listener of frameListeners) listener(now);
      }
    },
    sync: syncAll,
    stop: stopAll,
  };
}

/**
 * 적응형 재생 시계.
 * - 진행 막대: GPU 합성기 WAAPI(`useProgressBarAnimation`)가 120fps·144fps+를 전담하므로 JS 루프가 돌지 않는다(0Hz).
 * - 시간 표시(0:00)·접근성 값: `subscribeSecond`로 정수 초 경계에만 1Hz로 갱신한다.
 * - 동기화 가사 줄: `subscribeCue`로 다음 줄 경계 시각에만 정확히 깨어난다.
 * - 간주 점·싱크 맞추기 시계처럼 연속 프레임이 필요한 순간에만 `subscribeFrame`(rAF)을 켜고 끝나면 즉시 끈다.
 * - 창이 숨겨지거나(`document.hidden`) 해당 패널이 보이지 않을 때(`enabled === false`)는 모든 타이머·rAF·동기화를 멈춘다.
 */
export function usePlaybackClock(
  readMs: () => number,
  active: boolean,
  syncToken: number,
  enabled = true,
): Clock {
  const [controller] = useState(() => createClock(readMs));

  useLayoutEffect(() => {
    controller.configure(readMs, active, enabled);
  }, [controller, readMs, active, syncToken, enabled]);

  useEffect(() => {
    const onVisibilityChange = () => {
      if (document.hidden) controller.stop();
      else controller.sync();
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      document.removeEventListener("visibilitychange", onVisibilityChange);
      controller.stop();
    };
  }, [controller]);

  return controller.api;
}

/**
 * 진행 막대 채움 요소(`transform: scaleX`)를 순수 GPU 합성기 Web Animation(120fps·144fps+)으로 구동한다.
 * - 재생·노출 중: 남은 시간 동안 `scaleX(ratio) -> scaleX(1)` 선형 WAAPI 애니메이션 1개만 걸어
 *   메인 스레드 콜백 0Hz로 화면 주사율 전체(120Hz·144Hz·240Hz)에서 매끄럽게 흐르게 한다.
 * - 일시정지·스크럽·숨김·비활성: 애니메이션을 즉시 취소하고 현재 비율의 정적 `scaleX`로 고정해 CPU/GPU를 쓰지 않는다.
 */
export function useProgressBarAnimation(
  elementRef: RefObject<HTMLElement | null>,
  clock: Clock,
  {
    active,
    durationMs,
    scrubbing,
  }: {
    active: boolean;
    durationMs: number;
    scrubbing: boolean;
  },
): void {
  const animRef = useRef<Animation | null>(null);

  useEffect(() => {
    const safeDuration = Number.isFinite(durationMs) && durationMs > 0 ? durationMs : 0;
    const apply = (rawMs: number) => {
      const el = elementRef.current;
      if (!el) return;
      animRef.current?.cancel();
      animRef.current = null;
      const ms = Number.isFinite(rawMs) ? Math.max(0, rawMs) : 0;
      const ratio = safeDuration > 0 ? Math.min(1, ms / safeDuration) : 0;
      el.style.transform = `scaleX(${ratio})`;
      if (!active || scrubbing || document.hidden || safeDuration <= 0) return;
      const remaining = safeDuration - Math.min(ms, safeDuration);
      if (!Number.isFinite(remaining) || remaining <= 0) return;
      animRef.current = el.animate(
        [{ transform: `scaleX(${ratio})` }, { transform: "scaleX(1)" }],
        { duration: remaining, easing: "linear", fill: "forwards" },
      );
    };

    const stopForHidden = () => {
      const el = elementRef.current;
      animRef.current?.cancel();
      animRef.current = null;
      if (el && safeDuration > 0) {
        const raw = clock.readMs();
        const ms = Number.isFinite(raw) ? Math.max(0, raw) : 0;
        const ratio = Math.min(1, ms / safeDuration);
        el.style.transform = `scaleX(${ratio})`;
      }
    };

    const onVisibilityChange = () => {
      // 창이 다시 보일 때는 usePlaybackClock의 visibilitychange가 controller.sync() → subscribeSync를 호출하므로
      // 여기서 apply()를 중복 실행해 WAAPI 애니메이션을 두 번 취소·재생성하지 않는다.
      if (document.hidden) stopForHidden();
    };

    const unsubscribe = clock.subscribeSync((ms) => {
      if (!scrubbing) apply(ms);
    });
    if (scrubbing) stopForHidden();

    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      document.removeEventListener("visibilitychange", onVisibilityChange);
      unsubscribe();
      stopForHidden();
    };
  }, [elementRef, clock, active, durationMs, scrubbing]);
}
