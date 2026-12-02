import { useMemo } from "react";
import type { Song, Track } from "@/lib/song";
import { useQueue } from "./nowPlayingContext";

/**
 * 지금 곡을 목록(플레이리스트, 좋아요 표시한 곡)에 담는 곡 줄로 본 것.
 * 길이는 곡 정보에 있으면 그것을, 없으면(일반 영상) 현재 재생목록의 이 곡 줄이 아는 것을 쓴다.
 */
export function useSongTrack(song: Song): Track {
  const queue = useQueue();
  const queued = queue.tracks[queue.index];
  const durationSec = song.info?.durationSec ?? (queued?.videoId === song.videoId ? queued.durationSec : null);
  const artTrack = song.artTrack ?? undefined;
  return useMemo(
    () => ({
      videoId: song.videoId,
      title: song.title,
      artist: song.artist,
      durationSec,
      artTrack,
    }),
    [song.videoId, song.title, song.artist, durationSec, artTrack],
  );
}
