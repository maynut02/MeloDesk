import { memo, useCallback, useRef } from "react";
import { CollectionMenu, type CollectionMenuHandle } from "@/components/music/CollectionMenu";
import { Cover } from "@/components/music/Cover";
import scrollFade from "@/components/ScrollFade.module.css";
import { NAV_PAGES, navPage } from "@/components/topbar/navPages";
import topbar from "@/components/topbar/TopBar.module.css";
import { useAccountStatus } from "@/lib/account";
import { api } from "@/lib/api";
import { useAccountEpoch, useLibraryRevision } from "@/lib/library";
import type { LibraryPlaylist } from "@/lib/music";
import { musicHref, musicPage } from "@/lib/routes";
import { useSidePanel } from "@/lib/settings";
import { useDockMark, useDockable } from "@/lib/sidePanels";
import { useLoaded } from "@/lib/useLoaded";
import { Link, usePage } from "@/router";
import side from "./SidePanel.module.css";
import styles from "./NavPanel.module.css";

/** 보관함의 플레이리스트. 계정을 연결했을 때만 받는다(`account`가 비어 있으면 연결하지 않은 것이다). */
const loadPlaylists = async (account: string): Promise<LibraryPlaylist[]> => (account ? (await api.library()).playlists : []);

/**
 * 창 옆(왼쪽)에 고정한 메뉴. 창이 넓을 때(lib/sidePanels) 있고, 위쪽 막대의 메뉴 버튼이 넣었다 뺀다(NavMenu).
 * 위에는 화면으로 가는 항목(홈, 보관함, 재생 기록, 가사가 있는 곡)이, 그 아래에는 연결한 계정의 플레이리스트가 있어
 * 보관함을 거치지 않고 바로 들어간다. 플레이리스트를 오른쪽 클릭하면 그 메뉴(CollectionMenu)가 뜬다.
 * 페이지와 함께 재생 화면에 덮이므로 페이지 층(App의 PageLayer)에 둔다.
 */
export const NavPanel = memo(function NavPanel() {
  return useDockable() ? <DockedNav /> : null;
});

const NO_PLAYLISTS: readonly LibraryPlaylist[] = [];

function DockedNav() {
  // 뺀 동안에도 그려 둔다(hidden). 밀려 나가는 동안 내용이 보여야 하고(SidePanel.module.css), 다시 넣을 때 목록을 기다리지 않는다.
  const shown = useSidePanel("nav");
  useDockMark("nav", shown);
  // 재생 패널이 펼쳐져 주소가 /play/영상ID여도 router는 그 아래 깔린 페이지를 알려 준다.
  const pagePath = new URL(usePage(), "http://page").pathname;
  const connected = useAccountStatus()?.connected === true;
  // 계정을 바꾸면 앞 계정의 것을 버리고, 계정의 것을 고치면(플레이리스트를 만들거나 지움) 보이던 것을 둔 채 새로 받는다.
  const epoch = useAccountEpoch();
  const library = useLoaded(loadPlaylists, connected ? `account:${epoch}` : "", useLibraryRevision());
  const playlists = library.state === "ready" ? library.value : NO_PLAYLISTS;
  const menuRef = useRef<CollectionMenuHandle>(null);

  const opened = musicPage(pagePath);
  const openedId = opened?.kind === "playlist" && playlists.some((playlist) => playlist.id === opened.id) ? opened.id : null;
  // 목록에 있는 플레이리스트를 보고 있으면 그 줄을 밝히고, 그 위의 보관함 항목은 밝히지 않는다.
  const current = openedId === null ? navPage(pagePath) : null;

  const openMenu = useCallback((playlist: LibraryPlaylist, at: { x: number; y: number }) => {
    menuRef.current?.open(
      { kind: "playlist", id: playlist.id, title: playlist.title, editable: playlist.editable },
      at,
    );
  }, []);

  return (
    <nav className={`${side.panel} ${side.nav}`} aria-label="메뉴" hidden={!shown} inert={!shown}>
      {NAV_PAGES.map(({ page, href, label, Icon }) => (
        <Link key={page} href={href} aria-current={current === page ? "page" : undefined} className={topbar.item}>
          <Icon className={topbar.itemIcon} />
          <span className={topbar.itemLabel}>{label}</span>
        </Link>
      ))}
      {playlists.length > 0 ? (
        <>
          <div className={topbar.menuDivider} />
          <h2 className={topbar.groupLabel}>플레이리스트</h2>
          <NavPlaylistList playlists={playlists} openedId={openedId} onMenu={openMenu} />
          <CollectionMenu ref={menuRef} />
        </>
      ) : null}
    </nav>
  );
}

const NavPlaylistList = memo(function NavPlaylistList({
  playlists,
  openedId,
  onMenu,
}: {
  playlists: readonly LibraryPlaylist[];
  openedId: string | null;
  onMenu: (playlist: LibraryPlaylist, at: { x: number; y: number }) => void;
}) {
  return (
    <ul className={`${styles.list} ${scrollFade.fade}`}>
      {playlists.map((playlist) => (
        <NavPlaylistRow key={playlist.id} playlist={playlist} current={playlist.id === openedId} onMenu={onMenu} />
      ))}
    </ul>
  );
});

const NavPlaylistRow = memo(function NavPlaylistRow({
  playlist,
  current,
  onMenu,
}: {
  playlist: LibraryPlaylist;
  current: boolean;
  onMenu: (playlist: LibraryPlaylist, at: { x: number; y: number }) => void;
}) {
  return (
    <li
      onContextMenu={(event) => {
        event.preventDefault();
        onMenu(playlist, { x: event.clientX, y: event.clientY });
      }}
    >
      <Link href={musicHref(playlist)} aria-current={current ? "page" : undefined} className={`${topbar.item} ${styles.playlist}`}>
        <Cover src={playlist.thumbnail} className={styles.cover} />
        <span className={`${topbar.itemLabel} ${styles.name}`}>{playlist.title}</span>
      </Link>
    </li>
  );
});
