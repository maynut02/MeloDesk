import { useEffect, useRef } from "react";
import { useToast } from "@/lib/toast";
import styles from "./Toast.module.css";

/** 일반 알림이 떠 있는 시간. 짧은 한 줄을 읽고 남을 만큼이다. */
const SHOWN_MS = 3600;
/** 실패·오류 알림은 사용자가 원인을 읽을 수 있게 더 오래 머문다. */
const ERROR_SHOWN_MS = 5000;
const ERROR_HINT = /실패|못했습니다|없습니다|오류/;

/**
 * 알림(lib/toast의 showToast)을 화면 아래 가운데에 잠깐 띄운다. 루트 레이아웃에 하나만 둔다.
 * 메뉴·대화상자(최상위 층) 위에도 뜨도록 popover로 띄운다. 보조 기기에는 상태 알림(role="status")으로 읽힌다.
 * 포인터를 올리거나 초점이 들어가거나 창이 숨겨진 동안은 자동 닫힘 타이머를 잠시 멈춘다.
 */
export function ToastLayer() {
  const toast = useToast();
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const element = ref.current;
    if (!toast || !element) return;
    // 이미 떠 있어도 내렸다 다시 띄운다. 최상위 층은 나중에 뜬 것이 위라, 그사이 열린 메뉴·대화상자에 가리지 않게 맨 위로 올린다.
    if (element.matches(":popover-open")) element.hidePopover();
    element.showPopover();

    let remaining = ERROR_HINT.test(toast.message) ? ERROR_SHOWN_MS : SHOWN_MS;
    let timer = 0;
    let startedAt = 0;
    let hovered = element.matches(":hover");
    let focused = element.contains(document.activeElement);

    const isPaused = () => hovered || focused || document.hidden;

    let cleaned = false;
    const detach = () => {
      if (cleaned) return;
      cleaned = true;
      window.clearTimeout(timer);
      timer = 0;
      element.removeEventListener("pointerenter", onPointerEnter);
      element.removeEventListener("pointerleave", onPointerLeave);
      element.removeEventListener("focusin", onFocusIn);
      element.removeEventListener("focusout", onFocusOut);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };

    const dismiss = () => {
      detach();
      if (element.matches(":popover-open")) element.hidePopover();
    };

    const pause = () => {
      if (!timer) return;
      window.clearTimeout(timer);
      timer = 0;
      remaining = Math.max(0, remaining - (performance.now() - startedAt));
    };

    const resume = () => {
      if (timer || isPaused()) return;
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
    const onFocusIn = () => {
      focused = true;
      pause();
    };
    const onFocusOut = (event: FocusEvent) => {
      focused = event.relatedTarget instanceof Node && element.contains(event.relatedTarget);
      if (!focused) resume();
    };
    const onVisibilityChange = () => {
      if (document.hidden) pause();
      else resume();
    };

    element.addEventListener("pointerenter", onPointerEnter);
    element.addEventListener("pointerleave", onPointerLeave);
    element.addEventListener("focusin", onFocusIn);
    element.addEventListener("focusout", onFocusOut);
    document.addEventListener("visibilitychange", onVisibilityChange);
    resume();

    return detach;
  }, [toast]);

  return (
    <div ref={ref} popover="manual" className={styles.toast} role="status">
      {toast?.message}
    </div>
  );
}
