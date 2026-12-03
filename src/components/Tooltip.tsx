import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import styles from "./Tooltip.module.css";

/**
 * 말풍선을 띄울 요소 표시. 값이 있으면 그 글을, 비어 있으면 요소의 aria-label을, 그것도 없으면 요소의 글자를 보여 준다.
 * data-shortcut이 있으면 그 단축키를 글 옆에 함께 보여 준다.
 * CSS가 요소에 --tooltip: none을 주면 띄우지 않는다(칸이 좁을 때만 글자를 감추는 버튼은 글자가 보이는 동안 끈다).
 */
const SELECTOR = "[data-tooltip]";
/** 마우스를 올리고 이만큼 머물러야 뜬다. 지나가기만 해서는 뜨지 않게 한다. */
const SHOW_DELAY_MS = 500;
/** 말풍선이 닫힌 뒤 이 안에 옆 요소로 옮기면 기다리지 않고 바로 띄운다(버튼 줄을 훑어볼 때). */
const WARM_MS = 400;
/** 요소와 말풍선 사이 간격(px) */
const GAP_PX = 8;
/** 화면 가장자리에서 떨어뜨릴 최소 간격(px) */
const EDGE_PX = 8;

/** surface: 요소가 놓인 곳의 바탕색(--surface). instant: 연속 호버(WARM_MS) 전환 시 애니메이션 없이 즉시 스냅한다. */
type Tip = { text: string; shortcut: string | null; anchor: DOMRect; surface: string; instant: boolean };

/**
 * 버튼 등에 마우스를 올리거나 키보드로 초점을 옮기면 이름을 작은 알약으로 띄운다(미니 플레이어의 끄는 시간과 같은 모양).
 * 루트 레이아웃에 하나만 두고 문서 전체의 이벤트를 받아, 요소는 data-tooltip만 붙이면 된다.
 * 대화상자(최상위 층) 위에도 뜨도록 popover로 띄운다. 보조 기기는 요소의 aria-label을 읽으므로 말풍선은 읽지 않게 숨긴다.
 */
export function TooltipLayer() {
  const ref = useRef<HTMLDivElement>(null);
  /** 마지막으로 띄운 내용. 닫히는 동안에도 남겨 두어, 글이 먼저 사라져 빈 알약이 줄어드는 일이 없게 한다. */
  const [tip, setTip] = useState<Tip | null>(null);
  const [open, setOpen] = useState(false);

  useEffect(() => {
    /** 말풍선 대상(띄웠거나 띄우려고 기다리는 요소). 누른 요소는 벗어날 때까지 대상으로 남겨 다시 뜨지 않게 한다. */
    let target: Element | null = null;
    let timer = 0;
    let shown = false;
    let hiddenAt = -Infinity;

    const show = (element: Element, instant: boolean) => {
      // 메뉴가 펼쳐진 버튼은 메뉴가 곧 설명이다.
      if (element.getAttribute("aria-expanded") === "true") return;
      const text = element.getAttribute("data-tooltip") || element.getAttribute("aria-label") || element.textContent?.trim();
      if (!text || !element.isConnected) return;
      const style = getComputedStyle(element);
      if (style.getPropertyValue("--tooltip").trim() === "none") return;
      shown = true;
      setTip({
        text,
        shortcut: element.getAttribute("data-shortcut"),
        anchor: element.getBoundingClientRect(),
        surface: style.getPropertyValue("--surface"),
        instant,
      });
      setOpen(true);
    };
    const hide = () => {
      if (!timer && !shown) return;
      if (timer) {
        window.clearTimeout(timer);
        timer = 0;
      }
      if (shown) {
        hiddenAt = performance.now();
        shown = false;
        setOpen(false);
      }
    };
    const aim = (element: Element | null, immediate: boolean) => {
      if (element === target) return;
      const wasShown = shown;
      hide();
      target = element;
      if (!element) return;
      const warm = wasShown || performance.now() - hiddenAt < WARM_MS;
      if (immediate || warm) show(element, warm);
      else {
        timer = window.setTimeout(() => {
          timer = 0;
          show(element, false);
        }, SHOW_DELAY_MS);
      }
    };
    const closest = (node: EventTarget | null) => (node instanceof Element ? node.closest(SELECTOR) : null);

    const onPointerOver = (event: PointerEvent) => {
      // 터치는 누르는 순간 동작하므로 말풍선을 띄우지 않는다.
      if (event.pointerType === "mouse") aim(closest(event.target), false);
    };
    const onPointerOut = (event: PointerEvent) => {
      // 창 밖으로 나갔다.
      if (event.relatedTarget === null) aim(null, false);
    };
    const onPointerDown = () => hide();
    const onFocusIn = (event: FocusEvent) => {
      const element = closest(event.target);
      // 마우스로 눌러 생긴 초점에는 띄우지 않는다. 키보드로 옮겨 온 초점만 보인다.
      if (element && element === event.target && element.matches(":focus-visible")) aim(element, true);
    };
    const onFocusOut = (event: FocusEvent) => {
      if (closest(event.target) === target) aim(null, false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") hide();
    };

    document.addEventListener("pointerover", onPointerOver, { passive: true });
    document.addEventListener("pointerout", onPointerOut, { passive: true });
    document.addEventListener("pointerdown", onPointerDown, { capture: true, passive: true });
    document.addEventListener("focusin", onFocusIn);
    document.addEventListener("focusout", onFocusOut);
    document.addEventListener("keydown", onKeyDown, true);
    // 스크롤하거나 창 크기가 바뀌면 요소가 옮겨 가므로 닫는다.
    document.addEventListener("scroll", hide, { capture: true, passive: true });
    window.addEventListener("resize", hide, { passive: true });
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("pointerover", onPointerOver);
      document.removeEventListener("pointerout", onPointerOut);
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("focusin", onFocusIn);
      document.removeEventListener("focusout", onFocusOut);
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("scroll", hide, { capture: true });
      window.removeEventListener("resize", hide);
    };
  }, []);

  // 요소 아래에 띄우되, 화면 아래쪽 절반에 있는 요소(미니 플레이어 등)는 위에 띄운다.
  // 공간이 모자라면 반대쪽으로 뒤집고, 가로·세로 모두 화면 가장자리 안쪽(EDGE_PX)으로 당긴다.
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    if (!open || !tip) {
      if (element.matches(":popover-open")) element.hidePopover();
      return;
    }
    const { anchor } = tip;
    const preferBelow = anchor.top + anchor.height / 2 < window.innerHeight / 2;
    element.dataset.side = preferBelow ? "below" : "above";
    // 크기를 재려면 먼저 떠 있어야 한다. 위치와 방향은 같은 프레임 안에 정하므로 엉뚱한 자리가 보이지 않는다.
    if (!element.matches(":popover-open")) element.showPopover();
    const width = element.offsetWidth;
    const height = element.offsetHeight;
    const spaceBelow = window.innerHeight - EDGE_PX - (anchor.bottom + GAP_PX);
    const spaceAbove = anchor.top - GAP_PX - EDGE_PX;
    const below = preferBelow
      ? spaceBelow >= height || spaceBelow >= spaceAbove
      : !(spaceAbove >= height || spaceAbove >= spaceBelow);
    element.dataset.side = below ? "below" : "above";
    const maxLeft = Math.max(EDGE_PX, window.innerWidth - width - EDGE_PX);
    const left = Math.min(Math.max(anchor.left + anchor.width / 2 - width / 2, EDGE_PX), maxLeft);
    const rawTop = below ? anchor.bottom + GAP_PX : anchor.top - GAP_PX - height;
    const maxTop = Math.max(EDGE_PX, window.innerHeight - height - EDGE_PX);
    const top = Math.min(Math.max(rawTop, EDGE_PX), maxTop);
    element.style.left = `${left}px`;
    element.style.top = `${top}px`;
  }, [tip, open]);

  return (
    <div
      ref={ref}
      popover="manual"
      className={styles.tooltip}
      // 말풍선은 루트 레이아웃에 있어 그대로 두면 늘 페이지의 바탕색이다. 가리키는 요소 쪽의 바탕색을 따르게 하고,
      // 거기서 뽑는 색(--surface-raised)도 이 바탕에서 다시 뽑는다(data-surface. globals.css).
      style={tip ? ({ "--surface": tip.surface } as CSSProperties) : undefined}
      data-surface=""
      data-instant={open && tip?.instant ? "" : undefined}
      aria-hidden="true"
    >
      <span className={styles.text}>{tip?.text}</span>
      {tip?.shortcut ? <kbd className={styles.shortcut}>{tip.shortcut}</kbd> : null}
    </div>
  );
}
