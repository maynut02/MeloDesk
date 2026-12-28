import { api } from "@/lib/api";
import { ensureSortedLines } from "@/lib/lyrics";
import { MINI_LYRICS_VERSION_KEY, MINI_LYRICS_VIDEO_KEY } from "@/lib/lyricsPresence";
import type { LyricLine, Song } from "@/lib/song";

export type MiniSong = Pick<Song, "videoId" | "title" | "artist" | "artTrack" | "info"> & {
  lines: readonly LyricLine[];
};

export type MiniSongWatcher = { refresh: (reentry?: boolean) => Promise<void>; stop: () => void };

/** A → B → A로 돌아오면 처음 A를 떠날 때 끝나지 않은 IPC를 다시 받을 수 있다. */
const abandonedReads = new WeakSet<Promise<unknown>>();

/** 곡 정보는 처음 한 번만 받고, 같은 곡의 가사가 바뀌면 네트워크 없이 로컬 가사만 교체한다. */
export function watchMiniSong(videoId: string, showLyrics: boolean, publish: (song: MiniSong) => void): MiniSongWatcher {
  let active = true;
  let pending: Promise<unknown> | null = null;
  let song: MiniSong | null = null;
  let applied: string | null | undefined;
  if (showLyrics) {
    try {
      localStorage.setItem(MINI_LYRICS_VIDEO_KEY, videoId);
    } catch {
      // 저장소를 쓸 수 없어도 처음 받은 곡의 가사는 표시한다.
    }
  }

  let session = 0;
  const version = () => {
    if (!showLyrics) return null;
    try {
      return `${session}:${localStorage.getItem(MINI_LYRICS_VERSION_KEY)}`;
    } catch {
      return String(session);
    }
  };

  const refresh = async (reentry = false): Promise<void> => {
    // The compact WebView may use a different profile. Recheck only this
    // song's local lyrics on warm re-entry, even without a storage event.
    if (reentry) session++;
    if (!active || pending) return;
    let requested = version();
    if (applied === requested) return;
    try {
      while (active) {
        if (!song) {
          const read = api.song(videoId);
          pending = read;
          const loaded = await read.catch(() => null);
          if (!active) return;
          if (loaded?.videoId === videoId) {
            // 다른 곡을 보던 사이에는 이 곡의 변경 알림이 없다. 재사용한 응답에서는 메타데이터만 취한다.
            song = {
              videoId,
              title: loaded.title,
              artist: loaded.artist,
              artTrack: loaded.artTrack,
              info: loaded.info,
              lines: showLyrics && loaded.lyricsSynced && !abandonedReads.has(read) ? ensureSortedLines(loaded.lines) : [],
            };
          }
        } else {
          const read = api.lyricsSnapshot(videoId);
          pending = read;
          const snapshot = await read.catch(() => null);
          if (!active) return;
          if (!abandonedReads.has(read)) {
            if (!snapshot) {
              // 변경 전 가사는 숨기고, 창을 다시 열면 적용하지 못한 버전을 다시 읽는다.
              if (song.lines.length) publish({ ...song, lines: [] });
              return;
            }
            const { lyrics } = snapshot;
            song = { ...song, lines: lyrics?.synced ? ensureSortedLines(lyrics.lines) : [] };
          }
        }
        const latest = version();
        if (abandonedReads.has(pending) || latest !== requested) {
          requested = latest;
          continue;
        }
        if (song) {
          applied = requested;
          publish(song);
        }
        return;
      }
    } finally {
      pending = null;
    }
  };

  const stop = () => {
    active = false;
    if (showLyrics && pending) abandonedReads.add(pending);
  };
  return { refresh, stop };
}
