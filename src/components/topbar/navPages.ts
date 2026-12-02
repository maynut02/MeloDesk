import { CompassIcon, HistoryIcon, HomeIcon, LyricsIcon, PlaylistIcon } from "@/components/icons";
import { EXPLORE_HREF, HISTORY_HREF, LIBRARY_HREF, LYRICS_HREF, musicPage } from "@/lib/routes";

/** 메뉴에서 갈 수 있는 화면 */
export type NavPage = "home" | "explore" | "library" | "history" | "lyrics";

/** 메뉴의 항목들. 펼치는 메뉴(NavMenu)와 창 옆에 고정한 메뉴(NavPanel)가 함께 쓴다. */
export const NAV_PAGES = [
  { page: "home", href: "/", label: "홈", Icon: HomeIcon },
  { page: "explore", href: EXPLORE_HREF, label: "둘러보기", Icon: CompassIcon },
  { page: "library", href: LIBRARY_HREF, label: "보관함", Icon: PlaylistIcon },
  { page: "history", href: HISTORY_HREF, label: "재생 기록", Icon: HistoryIcon },
  { page: "lyrics", href: LYRICS_HREF, label: "가사가 있는 곡", Icon: LyricsIcon },
] as const satisfies readonly { page: NavPage; href: string; label: string; Icon: typeof HomeIcon }[];

/** 메뉴에서 밝혀 둘 항목: 그 화면이거나 그 안의 화면(보관함의 플레이리스트)이다. */
export function navPage(pagePath: string): NavPage | null {
  if (pagePath === "/") return "home";
  if (pagePath === EXPLORE_HREF) return "explore";
  if (pagePath === LIBRARY_HREF || musicPage(pagePath)?.kind === "playlist") return "library";
  if (pagePath === HISTORY_HREF) return "history";
  return pagePath === LYRICS_HREF ? "lyrics" : null;
}
