import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { prefersReducedMotion } from "@/lib/motion";
import { useToast } from "@/lib/toast";
import styles from "./Toast.module.css";

/** 일반 알림이 떠 있는 시간. 짧은 한 줄을 읽고 남을 만큼이다. */
const SHOWN_MS = 3600;
/** 실패·오류 알림은 사용자가 원인을 읽을 수 있게 더 오래 머문다. */
const ERROR_SHOWN_MS = 5000;
/** 아래로 이만큼 끌거나 빠르게 밀면 알림을 바로 닫는다. */
const SWIPE_SLOP_PX = 4;
const SWIPE_DISMISS_PX = 28;
const SWIPE_DISMISS_VELOCITY = 0.35;

type SwipeState = {
  pointerId: number;
  startY: number;
  lastY: number;
  lastTime: number;
  velocity: number;
  engaged: boolean;
};

/**
 * 알림(lib/toast의 showToast)을 화면 아래 가운데에 간결한 텍스트 알약으로 잠깐 띄운다. 루트 레이아웃에 하나만 둔다.
 * 메뉴·대화상자(최상위 층) 위에도 뜨도록 popover로 띄우고, 포인터를 올리거나 아래로 끄는 동안, 또는
 * 창이 숨겨진 동안은 자동 닫힘 타이머를 잠시 멈춘다.
 *
 * 화면 읽기 프로그램은 display: none에서 막 열린 popover의 라이브 영역을 놓칠 수 있으므로,
 * 항상 마운트된 시각적 숨김 라이브 영역(polite / assertive)을 별도로 유지해 정확히 읽히게 한다.
 */
export function ToastLayer() {
  const toast = useToast();
  const ref = useRef<HTMLDivElement>(null);
  const pulseRef = useRef<Animation | null>(null);
  const swipeRef = useRef<SwipeState | null>(null);
  const controlsRef = useRef<{ dismiss: () => void; setSwiping: (active: boolean) => void }>({
    dismiss: () => {},
    setSwiping: () => {},
  });
  const [dismissedId, setDismissedId] = useState<number | null>(null);

  useEffect(() => {
    const element = ref.current;
    if (!toast || !element) return;

    const wasOpen = element.matches(":popover-open");
    pulseRef.current?.cancel();
    pulseRef.current = null;
    swipeRef.current = null;
    element.style.removeProperty("--swipe-y");
    element.style.removeProperty("--swipe-opacity");
    delete element.dataset.swiping;

    // 최상위 층은 나중에 뜬 것이 위라, 그사이 열린 메뉴·대화상자에 가리지 않게 맨 위로 올린다.
    // 이미 떠 있던 상태에서 새 알림이 오면 CSS @starting-style이 다시 돌지 않으므로 짧은 WAAPI 재진입 펄스를 준다.
    if (wasOpen) {
      element.hidePopover();
      element.showPopover();
      if (!prefersReducedMotion()) {
        pulseRef.current = element.animate(
          [
            { opacity: 0.72, transform: "translateY(0.375rem) scale(0.975)" },
            { opacity: 1, transform: "translateY(0) scale(1)" },
          ],
          { duration: 200, easing: "cubic-bezier(0.23, 1, 0.32, 1)" },
        );
      }
    } else {
      element.showPopover();
    }

    let remaining = toast.durationMs ?? (toast.tone === "error" ? ERROR_SHOWN_MS : SHOWN_MS);
    let timer = 0;
    let startedAt = 0;
    let hovered = element.matches(":hover");
    let swiping = false;

    const isPaused = () => hovered || swiping || document.hidden;

    let cleaned = false;
    const detach = () => {
      if (cleaned) return;
      cleaned = true;
      window.clearTimeout(timer);
      timer = 0;
      element.removeEventListener("pointerenter", onPointerEnter);
      element.removeEventListener("pointerleave", onPointerLeave);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };

    const dismiss = () => {
      detach();
      pulseRef.current?.cancel();
      pulseRef.current = null;
      swipeRef.current = null;
      element.style.removeProperty("--swipe-y");
      element.style.removeProperty("--swipe-opacity");
      delete element.dataset.swiping;
      if (element.matches(":popover-open")) element.hidePopover();
      setDismissedId(toast.id);
    };

    const pause = () => {
      if (!timer) return;
      window.clearTimeout(timer);
      timer = 0;
      remaining = Math.max(0, remaining - (performance.now() - startedAt));
    };

    const resume = () => {
      if (cleaned || timer || isPaused()) return;
      if (remaining <= 0) {
        dismiss();
        return;
      }
      startedAt = performance.now();
      timer = window.setTimeout(() => {
        timer = 0;
        remaining = 0;
        dismiss();
      }, remaining);
    };

    const onPointerEnter = () => {
      hovered = true;
      pause();
    };
    const onPointerLeave = () => {
      hovered = false;
      resume();
    };
    const onVisibilityChange = () => {
      if (document.hidden) pause();
      else resume();
    };

    controlsRef.current = {
      dismiss,
      setSwiping: (active) => {
        swiping = active;
        if (active) pause();
        else resume();
      },
    };

    element.addEventListener("pointerenter", onPointerEnter);
    element.addEventListener("pointerleave", onPointerLeave);
    document.addEventListener("visibilitychange", onVisibilityChange);
    resume();

    return () => {
      detach();
      pulseRef.current?.cancel();
      pulseRef.current = null;
    };
  }, [toast]);

  const finishSwipe = (element: HTMLDivElement, drag: SwipeState, cancel: boolean) => {
    swipeRef.current = null;
    if (!drag.engaged) return;
    const distance = drag.lastY - drag.startY;
    delete element.dataset.swiping;
    element.style.removeProperty("--swipe-y");
    element.style.removeProperty("--swipe-opacity");
    controlsRef.current.setSwiping(false);
    if (!cancel && (distance >= SWIPE_DISMISS_PX || drag.velocity >= SWIPE_DISMISS_VELOCITY)) {
      controlsRef.current.dismiss();
    }
  };

  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!event.isPrimary || event.button !== 0 || toast?.dismissible === false) return;
    swipeRef.current = {
      pointerId: event.pointerId,
      startY: event.clientY,
      lastY: event.clientY,
      lastTime: event.timeStamp,
      velocity: 0,
      engaged: false,
    };
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = swipeRef.current;
    const element = ref.current;
    if (!drag || !element || drag.pointerId !== event.pointerId) return;
    if (event.pointerType === "mouse" && event.buttons === 0) {
      finishSwipe(element, drag, true);
      return;
    }
    const dy = event.clientY - drag.startY;
    if (!drag.engaged) {
      if (dy < SWIPE_SLOP_PX) return;
      drag.engaged = true;
      element.dataset.swiping = "";
      element.setPointerCapture(event.pointerId);
      controlsRef.current.setSwiping(true);
    }
    const dt = event.timeStamp - drag.lastTime;
    if (dt > 0) drag.velocity = (event.clientY - drag.lastY) / dt;
    drag.lastY = event.clientY;
    drag.lastTime = event.timeStamp;
    const offset = dy >= 0 ? dy : Math.max(-6, dy * 0.2);
    element.style.setProperty("--swipe-y", `${offset}px`);
    element.style.setProperty("--swipe-opacity", String(Math.max(0.2, 1 - Math.max(0, offset) / 80)));
  };

  const onPointerEnd = (event: ReactPointerEvent<HTMLDivElement>, cancel: boolean) => {
    const drag = swipeRef.current;
    const element = ref.current;
    if (drag && element && drag.pointerId === event.pointerId) finishSwipe(element, drag, cancel);
  };

  const tone = toast?.tone ?? "info";
  const activeToast = toast && toast.id !== dismissedId ? toast : null;
  const srText = activeToast ? (activeToast.id % 2 === 0 ? `${activeToast.message}\u200B` : activeToast.message) : "";

  return (
    <>
      <div className={styles.srOnly} role="status" aria-live="polite" aria-atomic="true">
        {activeToast && activeToast.tone !== "error" ? srText : ""}
      </div>
      <div className={styles.srOnly} role="alert" aria-live="assertive" aria-atomic="true">
        {activeToast && activeToast.tone === "error" ? srText : ""}
      </div>
      <div
        ref={ref}
        popover="manual"
        className={styles.toast}
        data-tone={tone}
        role={tone === "error" ? "alert" : "status"}
        aria-live="off"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={(event) => onPointerEnd(event, false)}
        onPointerCancel={(event) => onPointerEnd(event, true)}
        onLostPointerCapture={(event) => onPointerEnd(event, true)}
      >
        {toast?.message}
      </div>
    </>
  );
}
