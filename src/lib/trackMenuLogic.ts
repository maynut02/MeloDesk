import type { TrackMenuInfo } from "./music";

/** 곡 아티스트 순서대로 own-property에서 첫 비어 있지 않은 채널 ID를 찾고, 없으면 값 목록의 첫 ID를 돌려준다. */
export function resolveFallbackArtistId(
  artists: readonly string[],
  artistIds: Readonly<Record<string, string>> | null | undefined,
): string | null {
  if (!artistIds) return null;
  for (const name of artists) {
    if (Object.hasOwn(artistIds, name) && artistIds[name]) return artistIds[name];
  }
  for (const id of Object.values(artistIds)) {
    if (id) return id;
  }
  return null;
}

/** 곡 메뉴의 이동·계정 항목 대상 ID를 연결 상태와 fallback 메타데이터에 맞춰 정리한다. */
export function resolveTrackMenuTargets(
  info: TrackMenuInfo | null,
  connected: boolean,
  fallbackAlbumId?: string | null,
  fallbackArtistId?: string | null,
): {
  albumId: string | null;
  artistId: string | null;
  disliked: boolean;
  library: TrackMenuInfo["library"];
  pin: TrackMenuInfo["pin"];
} {
  return {
    albumId: info?.albumId ?? fallbackAlbumId ?? null,
    artistId: info?.artistId ?? fallbackArtistId ?? null,
    disliked: connected && info?.disliked === true,
    library: connected ? (info?.library ?? null) : null,
    pin: connected ? (info?.pin ?? null) : null,
  };
}
