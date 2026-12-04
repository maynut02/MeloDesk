import { useMemo, useRef, type PointerEvent, type RefObject } from "react";
import { prefersReducedMotion } from "./motion";

const DRAG_START_PX = 6;
const DEFAULT_GLIDE_MS = 240;
const REST_MS = 80;

type Drag = {
  pointerId: number;
  startX: number;
  startLeft: number;
  active: boolean;
  lastX: number;
  lastTime: number;
  velocity: number;
};

type DragOptions<T extends HTMLElement> = {
  /** 놓은 뒤 던진 빠르기에 곱해 더 미끄러지는 시간(ms). */
  glideMs?: number;
  /** 놓은 뒤 목표 위치(`targetLeft`)에 안착시킬 사용자 정의 콜백(카드 스냅 등). */
  onSettle?: (el: T, targetLeft: number) => void;
};

/**
 * 가로로 넘치는 줄(홈 분위기 칩, 검색 필터 칩, 선반 카드 줄 등)을 마우스로 잡아 끌어 좌우로 넘긴다.
 * 조금이라도 끌었으면 놓을 때 따라오는 click을 삼켜 카드·칩이 잘못 눌리지 않는다.
 */
export function useHorizontalDrag<T extends HTMLElement>(ref: RefObject<T | null>, options?: DragOptions<T>) {
  const dragRef = useRef<Drag | null>(null);
  const draggedRef = useRef(false);
  const glideMs = options?.glideMs ?? DEFAULT_GLIDE_MS;
  const onSettle = options?.onSettle;

  return useMemo(() => {
    const end = (event: PointerEvent<T>) => {
      const drag = dragRef.current;
      const el = ref.current;
      if (!drag || drag.pointerId !== event.pointerId) return;
      dragRef.current = null;
      if (!drag.active || !el) return;
      el.removeAttribute("data-dragging");
      if (el.hasPointerCapture(event.pointerId)) el.releasePointerCapture(event.pointerId);
      const thrown = event.timeStamp - drag.lastTime < REST_MS;
      const glide = thrown ? drag.velocity * glideMs : 0;
      if (onSettle) {
        onSettle(el, el.scrollLeft - glide);
        return;
      }
      if (!thrown || Math.abs(drag.velocity) < 0.05) return;
      const max = Math.max(0, el.scrollWidth - el.clientWidth);
      const target = Math.max(0, Math.min(max, el.scrollLeft - glide));
      const smooth = !prefersReducedMotion();
      el.scrollTo({ left: target, behavior: smooth ? "smooth" : "instant" });
    };

    return {
      onPointerDown: (event: PointerEvent<T>) => {
        const el = ref.current;
        draggedRef.current = false;
        if (!el || event.pointerType !== "mouse" || event.button !== 0 || el.scrollWidth <= el.clientWidth) return;
        dragRef.current = {
          pointerId: event.pointerId,
          startX: event.clientX,
          startLeft: el.scrollLeft,
          active: false,
          lastX: event.clientX,
          lastTime: event.timeStamp,
          velocity: 0,
        };
      },
      onPointerMove: (event: PointerEvent<T>) => {
        const drag = dragRef.current;
        const el = ref.current;
        if (!drag || !el || drag.pointerId !== event.pointerId) return;
        if ((event.buttons & 1) === 0) {
          if (drag.active) {
            el.removeAttribute("data-dragging");
            if (el.hasPointerCapture(event.pointerId)) el.releasePointerCapture(event.pointerId);
          }
          dragRef.current = null;
          return;
        }
        const dx = event.clientX - drag.startX;
        if (!drag.active) {
          if (Math.abs(dx) < DRAG_START_PX) return;
          drag.active = true;
          draggedRef.current = true;
          el.setPointerCapture(event.pointerId);
          el.setAttribute("data-dragging", "");
        }
        el.scrollLeft = drag.startLeft - dx;
        const dt = event.timeStamp - drag.lastTime;
        if (dt > 0) {
          drag.velocity = 0.7 * ((event.clientX - drag.lastX) / dt) + 0.3 * drag.velocity;
          drag.lastX = event.clientX;
          drag.lastTime = event.timeStamp;
        }
      },
      onPointerUp: end,
      onPointerCancel: end,
      onClickCapture: (event: { preventDefault: () => void; stopPropagation: () => void }) => {
        if (!draggedRef.current) return;
        draggedRef.current = false;
        event.preventDefault();
        event.stopPropagation();
      },
      onDragStart: (event: { preventDefault: () => void }) => event.preventDefault(),
    };
  }, [ref, glideMs, onSettle]);
}
