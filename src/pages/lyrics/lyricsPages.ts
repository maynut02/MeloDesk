import type { Track } from "@/lib/song";

/** 한 번에 더 보여 줄 곡 수. 새로고침은 IPC 한도 안에서 묶어서 읽는다. */
export const SONGS_PER_PAGE = 50;
const MAX_BATCH = 200;

export type SongPage = { tracks: Track[]; total: number };

/** 기존 줄 뒤에 추가하거나, 이미 펼친 범위만 처음부터 다시 읽어 한 번에 교체한다. */
export async function loadLyricsPages(
  fetchPage: (limit: number, offset: number) => Promise<SongPage>,
  depth: number,
  signal: AbortSignal,
  previous?: SongPage,
): Promise<SongPage> {
  const read = async (count: number, offset: number) => {
    const page = await fetchPage(Math.min(count, MAX_BATCH), offset);
    signal.throwIfAborted();
    return page;
  };

  // 추가 조회 중에 저장·삭제로 경계가 달라졌다면 잘못 이어 붙이지 않고 전체 범위를 한 번 다시 읽는다.
  for (let attempt = 0; attempt < 2; attempt++) {
    const first = !attempt && previous ? previous : await read(depth, 0);
    const count = Math.min(depth, first.total);
    if (first.tracks.length === count) return first;
    const tracks = first.tracks.slice();
    const seen = new Set<string>();
    for (const track of tracks) seen.add(track.videoId);
    while (tracks.length < count) {
      const next = await read(count - tracks.length, tracks.length);
      if (next.total !== first.total || !next.tracks.length || next.tracks.some((track) => seen.has(track.videoId))) break;
      for (const track of next.tracks) {
        tracks.push(track);
        seen.add(track.videoId);
      }
    }
    if (tracks.length === count) return { tracks, total: first.total };
  }
  throw new Error("가사 목록이 변경되었습니다. 다시 시도해 주세요.");
}
