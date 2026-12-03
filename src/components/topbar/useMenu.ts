import { useCallback, useEffect, useId, useRef, useState, type KeyboardEvent, type RefObject } from "react";

export type MenuState = {
  open: boolean;
  setOpen: (open: boolean | ((open: boolean) => boolean)) => void;
  /** 버튼과 패널을 감싸는 요소. 이 밖을 누르면 닫힌다. */
  rootRef: RefObject<HTMLDivElement | null>;
  /** 메뉴 버튼. Escape로 닫으면 여기로 초점을 돌린다. 감싸는 요소 밖에 있어도(떠 있는 곡 메뉴) 눌렀을 때 바깥으로 치지 않는다. */
  buttonRef: RefObject<HTMLButtonElement | null>;
  menuId: string;
  /** 패널(role="menu")에 단다. 위아래 화살표·Home·End로 항목을 옮기고 Tab으로 닫는다. */
  onMenuKeyDown: (event: KeyboardEvent<HTMLElement>) => void;
};

/**
 * 원형 버튼으로 여닫는 드롭다운 메뉴의 공통 동작(설정 메뉴, 재생 화면의 곡 메뉴, 곡 줄의 떠 있는 메뉴).
 * 열리면 `focusSelector`에 맞는 항목(없으면 첫 항목)에 초점을 둔다.
 */
export function useMenu(focusSelector = '[role^="menuitem"]'): MenuState {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const menuId = useId();

  useEffect(() => {
    if (!open) return;
    const root = rootRef.current;
    (root?.querySelector<HTMLElement>(focusSelector) ?? root?.querySelector<HTMLElement>('[role^="menuitem"]'))?.focus();

    const onPointerDown = (event: PointerEvent) => {
      const { target } = event;
      if (!(target instanceof Node) || !(rootRef.current?.contains(target) || buttonRef.current?.contains(target))) {
        setOpen(false);
      }
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      // 하위 메뉴가 Escape로 자기만 닫았으면(preventDefault) 메뉴는 그대로 둔다. 한글 조합을 취소하는 Escape도 건드리지 않는다.
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
      // Escape를 여기서 소비해 아래 깔린 재생 서랍·가사 화면까지 동시에 닫히지 않게 한다.
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      buttonRef.current?.focus();
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, focusSelector]);

  const onMenuKeyDown = useCallback((event: KeyboardEvent<HTMLElement>) => {
    const { key } = event;
    if (key === "Tab") {
      setOpen(false);
      return;
    }
    if (key !== "ArrowDown" && key !== "ArrowUp" && key !== "Home" && key !== "End") return;
    // 화면을 바꾸는 메뉴(설정)는 숨긴 화면을 inert로 막는다. 그 안의 항목은 건너뛴다.
    const items = [...event.currentTarget.querySelectorAll<HTMLElement>('[role^="menuitem"]')].filter(
      (item) => !item.closest("[inert]"),
    );
    if (items.length === 0) return;
    const index = document.activeElement instanceof HTMLElement ? items.indexOf(document.activeElement) : -1;
    let next: number;
    switch (key) {
      case "ArrowDown":
        next = (index + 1) % items.length;
        break;
      case "ArrowUp":
        next = (index - 1 + items.length) % items.length;
        break;
      case "Home":
        next = 0;
        break;
      default:
        next = items.length - 1;
        break;
    }
    event.preventDefault();
    items[next]?.focus();
  }, []);

  return { open, setOpen, rootRef, buttonRef, menuId, onMenuKeyDown };
}
