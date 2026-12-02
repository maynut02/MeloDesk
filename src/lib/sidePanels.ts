import { useLayoutEffect, useSyncExternalStore } from "react";
import type { SidePanel } from "./settings";

/**
 * 옆 패널(왼쪽의 메뉴, 오른쪽의 현재 재생목록)을 창 옆에 고정할 수 있는 창 폭.
 * 두 패널(14rem + 20rem과 가장자리 간격. globals.css)을 다 고정하고도 미니 플레이어가 버튼을 모두 보일 폭(38rem)이 남는 가장 좁은 창이다.
 * 이보다 좁으면 메뉴와 현재 재생목록은 버튼에서 펼쳐지는 패널이다(NavMenu, QueuePanel).
 */
const wide = window.matchMedia("(min-width: 76rem)");

function subscribe(listener: () => void): () => void {
  wide.addEventListener("change", listener);
  return () => wide.removeEventListener("change", listener);
}

function getWideMatches(): boolean {
  return wide.matches;
}

/** 창이 옆 패널을 고정할 만큼 넓은지 */
export function useDockable(): boolean {
  return useSyncExternalStore(subscribe, getWideMatches);
}

/**
 * 고정된 패널이 들어와 있는 동안(`shown`) <html>에 표시를 단다(data-nav-docked, data-queue-docked).
 * 그 표시로 페이지가 패널만큼 비키고 미니 플레이어가 패널에 닿지 않게 좁아진다(globals.css의 --page-left, --page-right).
 * 패널의 자리도 그 값에서 나오므로(SidePanel.module.css), 표시를 달고 떼는 것이 곧 패널을 밀어 넣고 빼는 것이다.
 * 패널과 같은 프레임에 움직이기 시작하도록 그리기 전에 단다.
 */
export function useDockMark(panel: SidePanel, shown: boolean): void {
  useLayoutEffect(() => {
    if (!shown) return;
    const root = document.documentElement;
    const name = `data-${panel}-docked`;
    root.setAttribute(name, "");
    return () => root.removeAttribute(name);
  }, [panel, shown]);
}
