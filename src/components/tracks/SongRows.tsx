import { memo, useCallback, useRef } from "react";
import { useNowPlaying } from "@/components/player/nowPlayingContext";
import type { MenuOrigin } from "@/components/topbar/floatingPlace";
import type { Track } from "@/lib/song";
import { TrackList } from "./TrackList";
import { TrackMenu, type TrackMenuHandle } from "./TrackMenu";

type Props = {
  tracks: readonly Track[];
  /** 화면을 읽는 프로그램이 읽는 목록 이름 */
  label: string;
  withLyrics?: boolean;
  /** 줄을 클릭했을 때 재생 동작. 비워 두면 그 곡 하나로 새 재생목록을 시작한다. */
  onPlay?: (index: number) => void;
  /** 재생 기록의 줄이다. 곡 메뉴에 "기록에서 삭제"가 생기고, 누르면 그 곡으로 부른다. */
  onRemoveFromHistory?: (track: Track) => void;
};

/**
 * 곡을 모아 보이는 목록(재생 기록, 가사가 있는 곡, 아티스트의 인기곡). 줄을 누르면 기본적으로 그 곡 하나로 현재 재생목록을
 * 새로 시작하며(onPlay로 목록 전체 재생을 지정할 수 있다), 줄 끝의 "…" 버튼이나 줄을 오른쪽 클릭하면 곡 메뉴가 열린다.
 */
export const SongRows = memo(function SongRows({ tracks, label, onPlay, onRemoveFromHistory, withLyrics }: Props) {
  const { play } = useNowPlaying();
  const menuRef = useRef<TrackMenuHandle>(null);

  const handlePlay = useCallback(
    (index: number) => {
      if (onPlay) {
        onPlay(index);
        return;
      }
      const track = tracks[index];
      if (track) play(track.videoId, track);
    },
    [onPlay, tracks, play],
  );

  const handleMenu = useCallback((track: Track, origin: MenuOrigin) => {
    menuRef.current?.open(track, origin);
  }, []);

  return (
    <>
      <TrackList tracks={tracks} label={label} onPlay={handlePlay} onMenu={handleMenu} />
      <TrackMenu ref={menuRef} onRemoveFromHistory={onRemoveFromHistory} withLyrics={withLyrics} />
    </>
  );
});
