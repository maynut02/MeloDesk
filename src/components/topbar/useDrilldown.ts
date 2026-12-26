import { useCallback, useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type RefObject } from "react";

/** 메뉴 안의 화면들이 쓰는 것. 하위 화면을 따로 그리는 컴포넌트(PlaylistPicker)에는 통째로 넘긴다. */
export type Drilldown = {
  /** 보고 있는 화면의 깊이. 0이 처음 화면이다. */
  depth: number;
  /** 앞 화면으로 돌아간다. */
  back: () => void;
  /** 깊이 level의 화면(.menuView)에 펼쳐 넣는다. 보이지 않는 화면은 옆으로 밀려 있고 inert로 막힌다. */
  view: (level: number) => { "data-state": "active" | "behind" | "ahead"; inert: boolean };
  /** 깊이 level의 화면을 여는 항목에 펼쳐 넣는다. */
  enterProps: (level: number) => {
    onClick: (event: MouseEvent<HTMLElement>) => void;
    onKeyDown: (event: KeyboardEvent<HTMLElement>) => void;
  };
};

export type DrilldownMenu = {
  /** 화면들을 겹쳐 두는 칸(.menuViewport)에 단다. */
  viewportRef: RefObject<HTMLDivElement | null>;
  /** 패널(role="menu")에 useMenu의 것 대신 단다. */
  onKeyDown: (event: KeyboardEvent<HTMLElement>) => void;
  drill: Drilldown;
};

/**
 * 드롭다운 메뉴 안의 화면 전환(드릴다운). 여러 가지를 고르거나 글자를 받는 항목은 이름만 두고, 누르면(→ 키도) 같은 패널 안에서
 * 그 화면이 옆에서 밀려 들어온다. 뒤로 버튼·← 키·Esc로 앞 화면으로 돌아간다. 하위 화면 안에 또 하위 화면을 둘 수 있다.
 * 따로 패널을 띄우지 않으니 좁은 화면에서도 잘리지 않는다. 모양은 TopBar.module.css의 .menuViewport·.menuView다.
 *
 * 화면들을 viewportRef 칸 바로 아래에 겹쳐 두고, 화면마다 drill.view(깊이)를 펼쳐 넣는다(처음 화면이 0).
 * 하위 화면을 여는 항목에는 drill.enterProps(그 화면의 깊이)를, 패널(role="menu")에는 useMenu의 것 대신 여기의 onKeyDown을 단다.
 */
export function useDrilldown(open: boolean, onMenuKeyDown: (event: KeyboardEvent<HTMLElement>) => void): DrilldownMenu {
  const [depth, setDepth] = useState(0);
  const viewportRef = useRef<HTMLDivElement>(null);
  /** 깊이마다 그 화면을 연 항목. 돌아오면 여기에 초점을 둔다. */
  const triggersRef = useRef<(HTMLElement | undefined)[]>([]);
  /** 화면을 바꾼 뒤 초점을 둘 곳을 정하는 방법. 메뉴를 처음 열 때는 useMenu가 맡으므로 비워 둔다. */
  const focusAfterSwitch = useRef<"enter" | "back" | null>(null);

  /** 직전 렌더의 열림 상태. 열림 직후(또는 닫힘 도중 재열림)에는 드릴다운 전환 없이 즉시 depth 0 높이를 맞춘다. */
  const prevOpenRef = useRef(false);

  // 다시 열 때 처음 화면부터 보인다. 닫는 동안에는 보던 화면을 그대로 두어, 처음 화면으로 밀려 돌아가며 닫히지 않게 한다.
  // 닫혀 있는 동안(display: none) 바꾸므로 화면 전환 효과도 보이지 않는다.
  const [wasOpen, setWasOpen] = useState(open);
  if (open !== wasOpen) {
    setWasOpen(open);
    if (open) setDepth(0);
  }

  // 패널 높이를 보이는 화면에 맞춘다. 높이가 바뀌는 동안 화면이 옆으로 밀리며 바뀐다.
  // 보이는 화면의 내용이 늘거나 줄어도(플레이리스트를 새로 만듦) 따라간다.
  // 처음 화면의 높이는 --first-height로 알려, 긴 목록을 담은 하위 화면이 그 높이까지 쓰게 한다(TopBar.module.css의 .menuListView).
  useLayoutEffect(() => {
    if (!open) {
      prevOpenRef.current = false;
      return;
    }
    const justOpened = !prevOpenRef.current;
    prevOpenRef.current = true;

    const viewport = viewportRef.current;
    const active = viewport?.querySelector<HTMLElement>(':scope > [data-state="active"]');
    const first = viewport?.querySelector<HTMLElement>(":scope > [data-state]");
    if (!viewport || !active || !first) return;
    if (justOpened) viewport.setAttribute("data-drill-reset", "");
    let lastFirstH = -1;
    let lastActiveH = -1;
    const fit = () => {
      const firstH = first.offsetHeight;
      if (firstH !== lastFirstH) {
        lastFirstH = firstH;
        viewport.style.setProperty("--first-height", `${firstH}px`);
      }
      const activeH = first === active ? firstH : active.offsetHeight;
      if (activeH !== lastActiveH) {
        lastActiveH = activeH;
        viewport.style.height = `${activeH}px`;
      }
    };
    fit();
    if (justOpened) {
      void viewport.offsetHeight;
      viewport.removeAttribute("data-drill-reset");
    }
    const observer = new ResizeObserver(fit);
    observer.observe(active);
    if (first !== active) observer.observe(first);
    const how = focusAfterSwitch.current;
    focusAfterSwitch.current = null;
    if (how === "back") {
      triggersRef.current[depth + 1]?.focus({ preventScroll: true });
    } else if (how === "enter") {
      // 지정된 항목이나 입력칸을 우선하고, 없으면 뒤로 버튼 다음 항목에 둔다.
      const items = active.querySelectorAll<HTMLElement>('[role^="menuitem"]');
      const target = active.querySelector<HTMLElement>("[data-initial-focus], input") ?? items[1] ?? items[0];
      target?.focus({ preventScroll: true });
    }
    return () => observer.disconnect();
  }, [open, depth]);

  const enter = (level: number, trigger: HTMLElement) => {
    triggersRef.current[level] = trigger;
    focusAfterSwitch.current = "enter";
    setDepth(level);
  };

  const back = useCallback(() => {
    focusAfterSwitch.current = "back";
    setDepth((value) => Math.max(0, value - 1));
  }, []);

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (depth > 0 && !event.nativeEvent.isComposing && (event.key === "ArrowLeft" || event.key === "Escape")) {
      // Escape가 메뉴 전체나 아래 화면까지 닫지 않도록 소비한다(useMenu 참고).
      event.preventDefault();
      event.stopPropagation();
      back();
      return;
    }
    onMenuKeyDown(event);
  };

  const view: Drilldown["view"] = (level) => ({
    "data-state": level === depth ? "active" : level < depth ? "behind" : "ahead",
    inert: level !== depth,
  });

  const enterProps: Drilldown["enterProps"] = (level) => ({
    onClick: (event: MouseEvent<HTMLElement>) => enter(level, event.currentTarget),
    onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
      if (event.key !== "ArrowRight") return;
      event.preventDefault();
      enter(level, event.currentTarget);
    },
  });

  return { viewportRef, onKeyDown, drill: { depth, back, view, enterProps } };
}
