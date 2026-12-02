import { memo, useRef } from "react";
import button from "@/components/Button.module.css";
import { PlayIcon } from "@/components/icons";
import { CollectionMenu, type CollectionMenuHandle } from "@/components/music/CollectionMenu";
import { Cover } from "@/components/music/Cover";
import { useNowPlaying } from "@/components/player/nowPlayingContext";
import { loadCollection } from "@/lib/library";
import type { LibraryPlaylist } from "@/lib/music";
import { musicHref } from "@/lib/routes";
import { Link } from "@/router";
import styles from "./library.module.css";

/**
 * 보관함의 플레이리스트 줄 목록. 줄을 누르면 그 플레이리스트로 들어간다.
 * 줄 끝의 버튼은 들어가지 않고 바로 재생하고(곡 목록을 그때 받는다), 줄을 오른쪽 클릭하면 그 플레이리스트의 메뉴(CollectionMenu)가 뜬다.
 */
export const PlaylistRows = memo(function PlaylistRows({ playlists }: { playlists: readonly LibraryPlaylist[] }) {
  const { playTracks } = useNowPlaying();
  const menuRef = useRef<CollectionMenuHandle>(null);

  return (
    <>
      <ul className={styles.list}>
        {playlists.map((playlist) => (
          <li
            key={playlist.id}
            className={styles.item}
            onContextMenu={(event) => {
              event.preventDefault();
              menuRef.current?.open(
                { kind: "playlist", id: playlist.id, title: playlist.title, editable: playlist.editable },
                { x: event.clientX, y: event.clientY },
              );
            }}
          >
            <Link href={musicHref(playlist)} className={styles.row}>
              <Cover src={playlist.thumbnail} className={styles.rowCover} />
              <span className={styles.text}>
                <span className={styles.title}>{playlist.title}</span>
                {playlist.subtitle ? <span className={styles.meta}>{playlist.subtitle}</span> : null}
              </span>
            </Link>
            {/* 링크 안에 버튼을 넣을 수 없어 줄 위 오른쪽 끝에 겹쳐 둔다. */}
            <button
              type="button"
              className={`${button.icon} ${button.filled} ${styles.rowPlay}`}
              aria-label={`${playlist.title} 재생`}
              data-tooltip="재생"
              onClick={() => {
                void loadCollection("playlist", playlist.id).then((collection) => {
                  if (collection) playTracks(collection.tracks, 0);
                });
              }}
            >
              <PlayIcon />
            </button>
          </li>
        ))}
      </ul>
      <CollectionMenu ref={menuRef} />
    </>
  );
});
