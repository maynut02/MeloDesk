import type { MusicSearch } from "./music";
import type { SongSearchPage } from "./song";
import type { Loaded } from "./useLoaded";

/** 이보다 긴 검색어는 받지 않는다. 화면(검색칸)과 백엔드(검색 요청)가 같은 값을 쓴다. */
export const MAX_QUERY_LENGTH = 100;

export type SearchFilter = "all" | "songs" | "videos" | "artists" | "albums" | "playlists";

export function requiresSearchAccount(filter: SearchFilter): boolean {
  return filter !== "all" && filter !== "songs";
}

/** 전체 탭에서 일부 요청만 실패해도 이미 받은 결과는 남긴다. 비로그인 검색의 music 값은 null이다. */
export function allSearchState(songs: Loaded<SongSearchPage>, music: Loaded<MusicSearch | null>) {
  if (songs.state === "loading" || music.state === "loading") return "loading";
  const extra = music.state === "ready" ? music.value : null;
  if (songs.state === "ready" && music.state === "ready" && !extra?.failedSections?.length) return "ready";
  if (songs.state === "ready" && songs.value.results.length) return "partial";
  return extra && (extra.topResult || extra.videos.length || extra.artists.length || extra.albums.length || extra.playlists.length)
    ? "partial"
    : "failed";
}
