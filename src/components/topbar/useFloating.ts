import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MenuState } from "./useMenu";

export type Floating = {
  /**
   * 열 때마다 하나씩 는다. 패널(.morph)의 key로 쓴다. 닫히는 중(줄어드는 300ms 동안)에 다른 자리에서 다시 열면 같은 요소는
   * "처음 그려질 때의 모양"(@starting-style)을 다시 받지 못해, 앞서 줄어들던 자리에서 거꾸로 펼쳐진다. 새 요소라야 새 자리에서 펼쳐진다.
   */
  session: number;
  /**
   * 패널을 연다. 자리(left·top 등)는 부르는 쪽이 정해 그린다.
   * @param anchor 패널이 붙은 요소(연 버튼, 오른쪽 클릭한 줄). 이 요소가 스크롤로 옮겨 가면 닫는다.
   * @param button 패널을 연 버튼. 없으면(오른쪽 클릭, 단축키) null이다.
   */
  show: (anchor: Element | null, button: HTMLButtonElement | null) => void;
};

/** 바깥을 누른 한 번의 누름에서 삼킬 것들. 누름(pointerdown) 뒤에 이어 오는 사건들이다. */
const PRESS_EVENTS = ["mousedown", "pointerup", "mouseup", "click"] as const;
/** 뗀 뒤에도 click이 오지 않으면(끌다 놓음, 누름이 취소됨) 삼키기를 그만두는 시간. 터치는 뗀 뒤 조금 있다가 click이 온다. */
const PRESS_END_MS = 500;

/**
 * 지금 눌린 누름이 끝날 때까지 그 누름이 아래 요소에 닿지 않게 삼킨다(문서보다 먼저 듣고 멈춘다).
 * 패널은 누르는 순간 닫히므로 패널의 effect에 걸어 두면 click이 오기 전에 걷힌다. 그래서 누름마다 따로 걸고, click을 삼키면 걷는다.
 */
function swallowPress(): void {
  let timer = 0;
  const stop = (event: Event) => {
    // 초점 옮기기·글자 고르기(mousedown), 링크로 가기(click)도 막는다.
    event.preventDefault();
    event.stopPropagation();
    if (event.type === "click") end();
  };
  const release = () => {
    window.clearTimeout(timer);
    timer = window.setTimeout(end, PRESS_END_MS);
  };
  const end = () => {
    window.clearTimeout(timer);
    for (const type of PRESS_EVENTS) window.removeEventListener(type, stop, true);
    window.removeEventListener("pointerup", release, true);
    window.removeEventListener("pointercancel", release, true);
    window.removeEventListener("blur", end);
  };
  for (const type of PRESS_EVENTS) window.addEventListener(type, stop, true);
  window.addEventListener("pointerup", release, true);
  window.addEventListener("pointercancel", release, true);
  window.addEventListener("blur", end);
}

/**
 * 최상위 층(popover)에 띄우는 패널의 공통 동작(곡 줄의 메뉴, 현재 재생목록). 모양은 TopBar.module.css의 .floating이다.
 * useMenu의 rootRef를 popover 요소에 단다. 여닫는 대로 popover를 보이고 숨기며, 연 버튼에 펼쳐져 있음을 표시하고,
 * 붙은 요소가 스크롤로 옮겨 가거나 창 크기가 바뀌면 닫고, 닫히면 초점을 열기 전 자리로 돌려준다.
 *
 * @param dismissOnly 바깥을 누르면 패널만 닫고 그 누름은 버린다(메뉴). 메뉴를 닫으려고 누른 것이 아래의 곡을 틀거나 링크로 가지 않는다.
 *   오른쪽 클릭은 그대로 둔다(다른 줄을 오른쪽 클릭하면 그 줄의 메뉴가 열린다). 현재 재생목록처럼 열어 둔 채 바깥을 쓰는 패널은 끈다.
 */
export function useFloating({ open, setOpen, rootRef, buttonRef }: MenuState, dismissOnly = false): Floating {
  const [session, setSession] = useState(0);
  const anchorRef = useRef<Element | null>(null);
  /** 닫히면 초점을 돌려줄 곳: 연 버튼, 버튼 없이 열었으면 그때 초점이 있던 곳 */
  const restoreRef = useRef<HTMLElement | null>(null);

  const show: Floating["show"] = useCallback(
    (anchor, button) => {
      buttonRef.current = button;
      anchorRef.current = anchor;
      restoreRef.current = button ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
      setSession((value) => value + 1);
      setOpen(true);
    },
    [buttonRef, setOpen],
  );

  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!root || open === root.matches(":popover-open")) return;
    if (open) root.showPopover();
    else root.hidePopover();
  }, [open, rootRef]);

  // 연 버튼에 펼쳐져 있음을 표시한다(보조 기기가 읽고, 펼쳐진 버튼에는 말풍선이 뜨지 않으며, 눌린 모습으로 남는다).
  // 버튼이 여럿이고(줄마다, 재생 화면과 미니 플레이어) 패널은 하나라서, 버튼을 다시 그리게 하지 않고 여기서 직접 붙인다.
  useEffect(() => {
    const button = buttonRef.current;
    if (!open || !button) return;
    button.setAttribute("aria-expanded", "true");
    return () => button.removeAttribute("aria-expanded");
  }, [open, session, buttonRef]);

  useEffect(() => {
    const root = rootRef.current;
    if (!open || !root) return;
    const close = () => setOpen(false);
    // 붙은 요소가 옮겨 가면 패널이 엉뚱한 자리에 남는다. 그 요소와 상관없는 스크롤(패널 안의 목록, 고정된 미니 플레이어 뒤의 페이지)은 그대로 둔다.
    const onScroll = (event: Event) => {
      if (event.target instanceof Node && anchorRef.current && event.target.contains(anchorRef.current)) close();
    };
    document.addEventListener("scroll", onScroll, { capture: true, passive: true });
    window.addEventListener("resize", close, { passive: true });
    return () => {
      document.removeEventListener("scroll", onScroll, { capture: true });
      window.removeEventListener("resize", close);
      // 닫히면 패널 안에 있던 초점이 갈 곳을 잃는다. 다른 곳을 눌러 닫았으면 초점은 곧 그리로 간다.
      const focused = document.activeElement;
      if (!focused || focused === document.body || root.contains(focused)) restoreRef.current?.focus();
    };
  }, [open, setOpen, rootRef]);

  useEffect(() => {
    if (!open || !dismissOnly) return;
    const onPointerDown = (event: PointerEvent) => {
      if (event.button !== 0 || !(event.target instanceof Node) || rootRef.current?.contains(event.target)) return;
      // 문서에서 바깥 누름을 듣는 쪽(useMenu)에 닿기 전에 멈춘다. 이 메뉴를 띄운 패널(현재 재생목록, 검색칸 목록)은 열린 채 남는다.
      event.stopPropagation();
      swallowPress();
      setOpen(false);
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    return () => window.removeEventListener("pointerdown", onPointerDown, true);
  }, [open, dismissOnly, setOpen, rootRef]);

  // 이 화면이 숨겨질 때(다른 페이지로 감. Activity가 effect를 정리한다) 떠 있던 패널도 닫는다.
  useEffect(() => () => setOpen(false), [setOpen]);

  return { session, show };
}
