import { isBrowseParams, type BrowseTarget, type MusicLink, type MusicLinkKind, type ShelfMore } from "./music";
import { isVideoId } from "./youtube";

/** 곡 재생 화면 주소 */
export function playHref(videoId: string): string {
  return `/play/${encodeURIComponent(videoId)}`;
}

/** 재생 화면 주소면 그 영상 ID, 아니면 null */
export function playVideoId(pathname: string): string | null {
  const id = /^\/play\/([^/]+)$/.exec(pathname)?.[1];
  return id && isVideoId(id) ? id : null;
}

/** 곡 검색 결과 화면 주소 */
export function searchHref(query: string): string {
  return `/search?q=${encodeURIComponent(query)}`;
}

/** 검색 결과 가운데 곡만 끝까지 보는 화면 주소 */
export function songSearchHref(query: string): string {
  return `${searchHref(query)}&only=songs`;
}

/** 보관함 화면 주소 */
export const LIBRARY_HREF = "/library";

/** 앨범·아티스트·플레이리스트 화면의 주소. ID는 영문·숫자·-·_뿐이다. */
export function musicHref(link: Pick<MusicLink, "kind" | "id">): string {
  return `/${link.kind}/${encodeURIComponent(link.id)}`;
}

/** 주소가 앨범·아티스트·플레이리스트 화면이면 그 종류와 ID, 아니면 null */
export function musicPage(pathname: string): Pick<MusicLink, "kind" | "id"> | null {
  const match = /^\/(album|artist|playlist)\/([\w-]+)$/.exec(pathname);
  return match ? { kind: match[1] as MusicLinkKind, id: match[2] } : null;
}

/** 둘러보기 화면 주소 */
export const EXPLORE_HREF = "/explore";

/** 카드를 모아 보이는 화면(둘러보기에서 가는 화면들, 아티스트의 앨범 전체)의 주소 */
export function browseHref(target: BrowseTarget): string {
  return `/browse/${encodeURIComponent(target.id)}${target.params ? `?p=${encodeURIComponent(target.params)}` : ""}`;
}

/** 주소가 카드를 모아 보이는 화면이면 그것이 가리키는 것, 아니면 null */
export function browsePage(url: URL): BrowseTarget | null {
  const id = /^\/browse\/([\w-]+)$/.exec(url.pathname)?.[1];
  const params = url.searchParams.get("p") ?? "";
  return id && isBrowseParams(params) ? { id, params } : null;
}

/** 묶음의 "모두 보기"가 가는 주소 */
export function moreHref(more: ShelfMore): string {
  return more.kind === "playlist" ? musicHref(more) : browseHref(more);
}

/** 재생 기록 화면 주소 */
export const HISTORY_HREF = "/history";

/** 가사가 있는 곡 화면 주소 */
export const LYRICS_HREF = "/lyrics";
