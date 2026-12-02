import type { CSSProperties } from "react";

/** 떠 있는 메뉴를 연 곳: 줄 끝의 "…" 버튼, 또는 오른쪽 클릭한 자리(화면 좌표) */
export type MenuOrigin = HTMLButtonElement | { x: number; y: number };

/** 펼침 패널의 안쪽 여백(rem). globals.css의 --panel-pad와 같은 값이다. */
export const PANEL_PAD_REM = 0.375;
/** 패널의 폭(TopBar.module.css의 .menu) */
const WIDTH_REM = 19;
/**
 * 이만큼(rem) 자리가 있어야 아래로 펼친다. 모자라면 위아래 중 넓은 쪽으로 펼친다.
 * 흔한 처음 화면(제목, 항목 아홉 줄, 구분선, 구분선 양쪽 묶음 안의 항목 사이 틈 일곱(1px씩). 27.65rem)이 들어가는 높이다.
 * 그보다 긴 메뉴(가사가 저장된 곡, 플레이리스트 안의 곡: 열두 줄)는 남은 높이 안에서 스크롤한다(TopBar.module.css의 .menuItems).
 * 하위 화면은 처음 화면보다 높아지지 않는다(.menuListView).
 */
const NEED_REM = 28;
/** 화면 가장자리에서 떨어뜨릴 간격(px) */
const EDGE_PX = 8;
/** 위로 펼칠 때 버튼과 패널 사이 간격(px) */
const GAP_PX = 8;

/**
 * 떠 있는 메뉴(곡 줄의 메뉴, 플레이리스트 줄의 메뉴)를 놓을 자리(화면 좌표). TopBar.module.css의 .floating이 이 값으로 그린다.
 * - 버튼에서 아래로 펼칠 자리가 있으면 버튼 자리(left, top, size)에 겹쳐 놓아, 버튼이 그대로 커져 패널이 된다.
 * - 아니면(오른쪽 클릭, 아래에 자리가 없는 버튼) 한 점에서 펼친다. left는 패널의 왼쪽 끝, top은 그 점의 높이,
 *   ox는 패널 왼쪽 끝에서 그 점까지의 거리다.
 * room은 펼치는 쪽으로 화면 끝까지 남은 높이다. 긴 목록(플레이리스트)이 이 안에서 스크롤한다.
 */
export type MenuPlace =
  | { side: null; left: number; top: number; size: number; room: number }
  | { side: "below" | "above"; left: number; top: number; ox: number; room: number };

export type PlaceMenuOptions = {
  /** 버튼 기준 정렬 방향. `"end"`(기본값: 오른쪽 끝 `"…"` 버튼, 왼쪽으로 펼침), `"start"`(왼쪽 버튼: 왼쪽 선에 맞춰 오른쪽으로 펼침). */
  align?: "start" | "end";
};

export function placeMenu(origin: MenuOrigin, options?: PlaceMenuOptions): MenuPlace {
  const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
  const width = Math.min(WIDTH_REM * rem, innerWidth - 2 * rem);
  const align = options?.align ?? "end";

  /**
   * 기준 영역(leftEdge..rightEdge)에서 위나 아래로 펼친다.
   * 오른쪽으로 펼칠 때는 패널 왼쪽 끝을 leftEdge에, 왼쪽으로 펼칠 때는 패널 오른쪽 끝을 rightEdge에 맞춘다.
   * 화면을 벗어나면 반대쪽으로 뒤집고, 그래도 벗어나면 화면 안쪽 여백(EDGE_PX)으로 당긴다.
   */
  const atAnchor = (
    leftEdge: number,
    rightEdge: number,
    originX: number,
    above: number,
    below: number,
    preferLeft: boolean,
  ): MenuPlace => {
    const fitsRight = leftEdge + width <= innerWidth - EDGE_PX;
    const fitsLeft = rightEdge - width >= EDGE_PX;
    const rawLeft =
      (preferLeft && fitsLeft) || (!fitsRight && fitsLeft)
        ? rightEdge - width
        : fitsRight
          ? leftEdge
          : preferLeft
            ? rightEdge - width
            : leftEdge;
    const left = Math.max(EDGE_PX, Math.min(rawLeft, innerWidth - width - EDGE_PX));
    const roomBelow = innerHeight - below - EDGE_PX;
    const roomAbove = above - EDGE_PX;
    const ox = Math.min(Math.max(originX - left, 0), width);
    return roomBelow >= NEED_REM * rem || roomBelow >= roomAbove
      ? { side: "below", left, top: below, ox, room: roomBelow }
      : { side: "above", left, top: above, ox, room: roomAbove };
  };

  if (!(origin instanceof HTMLElement)) {
    return atAnchor(origin.x, origin.x, origin.x, origin.y, origin.y, false);
  }
  const rect = origin.getBoundingClientRect();
  const pad = PANEL_PAD_REM * rem;
  const room = innerHeight - (rect.top - pad) - EDGE_PX;
  if (align === "end" && room >= NEED_REM * rem && rect.right + pad - width >= EDGE_PX) {
    return { side: null, left: rect.left, top: rect.top, size: rect.width, room };
  }
  const centerX = rect.left + rect.width / 2;
  return atAnchor(rect.left, rect.right, centerX, rect.top - GAP_PX, rect.bottom + GAP_PX, align === "end");
}

/** 그 자리를 떠 있는 요소(.floating)에 펼쳐 넣을 속성으로 바꾼다. */
export function menuPlaceProps(place: MenuPlace): { "data-side": MenuPlace["side"] | undefined; style: CSSProperties } {
  return {
    "data-side": place.side ?? undefined,
    style: {
      left: place.left,
      top: place.top,
      // 현재 재생목록 패널 안에서 열릴 때 그 패널의 폭을 물려받지 않게 늘 적는다.
      "--menu-width": `${WIDTH_REM}rem`,
      "--room": `${place.room}px`,
      [place.side ? "--ox" : "--trigger"]: `${place.side ? place.ox : place.size}px`,
    } as CSSProperties,
  };
}
