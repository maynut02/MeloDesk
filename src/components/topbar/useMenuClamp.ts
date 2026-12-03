import { useLayoutEffect, type RefObject } from "react";

const EDGE_PX = 12;

/**
 * 오른쪽 정렬 펼침 패널(.menu)이 좁은 창에서 왼쪽 화면 밖으로 잘리지 않도록
 * 가로 보정량(--dx)을 계산해 패널에 주입한다.
 * CSS의 right와 --collapsed가 같은 --dx를 참조하므로 접힘 원점은 트리거 버튼 자리에 고정된다.
 */
export function useMenuClamp(
  panelRef: RefObject<HTMLElement | null>,
  triggerRef: RefObject<HTMLElement | null>,
  open: boolean,
): void {
  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!open || !panel) return;

    let lastValue = "";

    const clamp = () => {
      const trigger = triggerRef.current;
      if (!trigger) return;
      const triggerRect = trigger.getBoundingClientRect();
      const pad = parseFloat(getComputedStyle(panel).paddingRight) || 0;
      const width = panel.offsetWidth;
      if (width <= 0) return;

      // --dx = 0일 때 패널의 오른쪽 끝은 triggerRect.right + pad, 왼쪽 끝은 그보다 width만큼 왼쪽이다.
      const naturalLeft = triggerRect.right + pad - width;
      const maxShift = Math.max(0, window.innerWidth - EDGE_PX - (triggerRect.right + pad));
      const shift = naturalLeft < EDGE_PX ? Math.min(EDGE_PX - naturalLeft, maxShift) : 0;
      const nextValue = `${Math.round(shift)}px`;
      if (nextValue !== lastValue) {
        lastValue = nextValue;
        panel.style.setProperty("--dx", nextValue);
      }
    };

    clamp();
    window.addEventListener("resize", clamp);
    const observer = new ResizeObserver(clamp);
    observer.observe(panel);
    return () => {
      window.removeEventListener("resize", clamp);
      observer.disconnect();
    };
  }, [panelRef, triggerRef, open]);
}
