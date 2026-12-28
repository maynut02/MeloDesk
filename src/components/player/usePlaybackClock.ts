import { useEffect, useLayoutEffect, useState, type RefObject } from "react";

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
   * 프레임 구독과 한 프레임 안에 닥친 경계는 같은 rAF를 쓴다.
   */
  subscribeFrame(listener: (ms: number) => void): () => void;
  /**
   * 탐색·재생/일시정지·곡 변경·창 복귀·큰 드리프트 보정 때만 다시 그린다.
   */
  subscribeSync(listener: (ms: number) => void): () => void;
};

type CueEntry = {
  nextAt: (ms: number) => number | null;
  listener: (ms: number) => void;
  target: number;
};

const MAX_TIMER_MS = 60_000;
const FRAME_WINDOW_MS = 1000 / 60;
const STALLED_RETRY_MS = 1000;
const nextSecond = (ms: number) => (Math.floor(ms / 1000) + 1) * 1000;

function createClock(initialReadMs: () => number) {
  let readMs = initialReadMs;
  let active = false;
  let enabled = true;
  let timer: number | undefined;
  let frameId: number | undefined;
  let lastWakeMs = -1;
  const cueEntries = new Set<CueEntry>();
  const frameListeners = new Set<(ms: number) => void>();
  const syncListeners = new Set<(ms: number) => void>();

  const running = () => active && enabled && !document.hidden;
  const safeReadMs = (): number => {
    const raw = readMs();
    return Number.isFinite(raw) ? Math.max(0, raw) : 0;
  };

  const stopAll = () => {
    if (timer !== undefined) {
      window.clearTimeout(timer);
      timer = undefined;
    }
    if (frameId !== undefined) {
      window.cancelAnimationFrame(frameId);
      frameId = undefined;
    }
  };

  // 초·가사·진행 픽셀 중 가장 이른 경계 하나만 예약한다. 짧은 곡의 촘촘한 경계는
  // 프레임 구독과 같은 rAF로 묶어 한 화면에 여러 번 깨지 않는다.
  const schedule = (now: number, minDelay = 0) => {
    stopAll();
    if (!running()) return;
    let delay = 0;
    if (frameListeners.size === 0) {
      let target = Infinity;
      for (const entry of cueEntries) target = Math.min(target, entry.target);
      if (target === Infinity) return;
      delay = target - now;
    }
    delay = Math.max(minDelay, delay);
    if (delay < FRAME_WINDOW_MS) frameId = window.requestAnimationFrame(wake);
    else timer = window.setTimeout(wake, Math.min(MAX_TIMER_MS, Math.ceil(delay)));
  };

  const notify = (entry: CueEntry, now: number) => {
    entry.listener(now);
    const target = entry.nextAt(now);
    entry.target = target !== null && target > now ? target : Infinity;
  };

  function wake() {
    timer = undefined;
    frameId = undefined;
    if (!running()) return;
    const now = safeReadMs();
    // 곡 끝에서 보간 시각이 고정되면 바로 뒤의 경계를 계속 기다리지 않는다.
    // 상태 변경·탐색 때는 즉시 동기화하고, 별도 신호 없이 다시 진행하는 경우도 놓치지 않는다.
    if (now === lastWakeMs) {
      schedule(now, STALLED_RETRY_MS);
      return;
    }
    lastWakeMs = now;
    // 타이머 지연은 누적하지 않는다. 일찍 깨면 기다리고, 늦게 깨면 현재 위치로 바로 건너뛴다.
    for (const entry of cueEntries) {
      if (entry.target <= now) notify(entry, now);
    }
    for (const listener of frameListeners) listener(now);
    schedule(now);
  }

  const subscribeCue: Clock["subscribeCue"] = (nextAt, listener) => {
    const entry: CueEntry = { nextAt, listener, target: Infinity };
    cueEntries.add(entry);
    const now = safeReadMs();
    notify(entry, now);
    schedule(now);
    return () => {
      cueEntries.delete(entry);
      schedule(safeReadMs());
    };
  };

  const syncAll = () => {
    if (!enabled) return;
    lastWakeMs = -1;
    const now = safeReadMs();
    for (const listener of syncListeners) listener(now);
    for (const entry of cueEntries) notify(entry, now);
    for (const listener of frameListeners) listener(now);
    schedule(now);
  };

  const api: Clock = {
    readMs: safeReadMs,
    subscribeSecond(listener) {
      return subscribeCue(nextSecond, listener);
    },
    subscribeCue,
    subscribeFrame(listener) {
      frameListeners.add(listener);
      const now = safeReadMs();
      listener(now);
      schedule(now);
      return () => {
        frameListeners.delete(listener);
        if (frameListeners.size === 0) schedule(safeReadMs());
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
      if (!enabled || document.hidden) stopAll();
      else syncAll();
    },
    sync: syncAll,
    stop: stopAll,
  };
}

/**
 * 적응형 재생 시계.
 * - 진행 막대: 화면에서 다음 물리 픽셀로 바뀔 때만 갱신한다. 초·가사와 하나의 타이머를 공유한다.
 * - 시간 표시(0:00)·접근성 값: `subscribeSecond`로 정수 초 경계에만 1Hz로 갱신한다.
 * - 동기화 가사 줄: `subscribeCue`로 다음 줄 경계 시각에만 정확히 깨어난다.
 * - 간주 점·싱크 맞추기 시계처럼 연속 프레임이 필요한 순간에만 `subscribeFrame`으로 구독한다.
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
 * 합성기가 매 프레임 그리지 않도록 가장 가까운 물리 픽셀이 바뀌는 순간만 시계에 예약한다.
 * 스크럽 중에는 포인터 입력이 직접 두 채움을 그린다. 미니는 모핑 전 전체 폭을 기준으로 한다.
 */
export function useProgressBarAnimation(
  elementRef: RefObject<HTMLElement | null>,
  clock: Clock,
  {
    active,
    durationMs,
    scrubbing,
    trackRef = elementRef,
    mirrorRef,
  }: {
    active: boolean;
    durationMs: number;
    scrubbing: boolean;
    trackRef?: RefObject<HTMLElement | null>;
    mirrorRef?: RefObject<HTMLElement | null>;
  },
): void {
  useLayoutEffect(() => {
    const el = elementRef.current;
    const track = trackRef.current;
    if (!el || !track || scrubbing) return;
    const mirror = mirrorRef?.current;
    const duration = Number.isFinite(durationMs) && durationMs > 0 ? durationMs : 0;
    let pixels = 0;
    let pixel = -1;
    // 판정과 예약에 같은 반 픽셀 시각을 써서 반올림 오차로 이미 지난 경계를 다시 예약하지 않는다.
    const boundary = (px: number) => ((px + 0.5) / pixels) * duration;
    const paint = (ms: number) => {
      let ratio = duration ? Math.min(1, ms / duration) : 0;
      if (pixels) {
        let next = Math.floor(ratio * pixels);
        if (next < pixels && ms >= boundary(next)) next++;
        if (next === pixel) return;
        pixel = next;
        ratio = pixel / pixels;
      }
      const transform = `scaleX(${ratio})`;
      el.style.setProperty("transform", transform);
      mirror?.style.setProperty("transform", transform);
    };

    if (!active || !duration) return clock.subscribeSync(paint);

    paint(clock.readMs());
    const nextPixel = () => (pixel < pixels ? boundary(pixel) : null);
    let unsubscribe: (() => void) | undefined;
    const observer = new ResizeObserver(([entry]) => {
      const width = entry.devicePixelContentBoxSize[0].inlineSize;
      if (pixels === width) return;
      pixels = width;
      pixel = -1;
      unsubscribe?.();
      unsubscribe = pixels ? clock.subscribeCue(nextPixel, paint) : undefined;
    });
    observer.observe(track, { box: "device-pixel-content-box" });
    return () => {
      observer.disconnect();
      unsubscribe?.();
    };
  }, [elementRef, trackRef, mirrorRef, clock, active, durationMs, scrubbing]);
}
