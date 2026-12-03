import { useMemo, useRef, useState, type CSSProperties } from "react";
import button from "@/components/Button.module.css";
import { CloseIcon, PlusIcon, RefreshIcon, SearchIcon } from "@/components/icons";
import { ConnectNotice } from "@/components/music/ConnectNotice";
import { Shelf } from "@/components/music/Shelf";
import { PageScroll } from "@/components/PageScroll";
import { Backdrop } from "@/components/player/Backdrop";
import { Section } from "@/components/Section";
import { useMorphDuration } from "@/components/topbar/morphDuration";
import { revealOrder } from "@/components/topbar/reveal";
import topbar from "@/components/topbar/TopBar.module.css";
import { useFloating } from "@/components/topbar/useFloating";
import { useMenu } from "@/components/topbar/useMenu";
import { NewPlaylistForm } from "@/components/tracks/NewPlaylistForm";
import { SkeletonRows, useContentFade } from "@/components/tracks/SkeletonRows";
import { useAccountStatus } from "@/lib/account";
import { api } from "@/lib/api";
import { createPlaylist, useAccountEpoch, useLibraryRevision } from "@/lib/library";
import { usePageTitle } from "@/lib/title";
import { useLoaded } from "@/lib/useLoaded";
import page from "../page.module.css";
import { PlaylistRows } from "./PlaylistRows";
import styles from "./library.module.css";

const loadLibrary = () => api.library();

type LibraryTab = "all" | "playlists" | "albums" | "artists";

const TABS: readonly { id: LibraryTab; label: string }[] = [
  { id: "all", label: "전체" },
  { id: "playlists", label: "플레이리스트" },
  { id: "albums", label: "앨범" },
  { id: "artists", label: "아티스트" },
];

/**
 * 보관함(/library): 연결한 YouTube Music 계정의 플레이리스트(좋아요 표시한 음악 포함)·앨범·아티스트.
 * 분류 칩과 빠른 필터 입력으로 항목을 즉시 추릴 수 있고, 맨 윗줄의 "+" 버튼으로 공개 범위를 골라 새 플레이리스트를 만든다.
 */
export function LibraryPage() {
  usePageTitle("보관함");
  const account = useAccountStatus();
  const connected = account?.connected === true;
  return (
    <>
      <Backdrop />
      <PageScroll>
        <main className={page.main}>
          <div className={page.top}>
            <h1 className={page.heading}>보관함</h1>
            {connected ? <NewPlaylist /> : null}
          </div>
          {account?.connected === false ? (
            <ConnectNotice>Google 계정을 연결하면 내 플레이리스트와 좋아요 표시한 음악이 표시됩니다.</ConnectNotice>
          ) : connected ? (
            <Contents />
          ) : (
            <Loading />
          )}
        </main>
      </PageScroll>
    </>
  );
}

function Loading() {
  return (
    <div aria-busy="true" aria-label="불러오는 중">
      <SkeletonRows count={6} />
    </div>
  );
}

function Contents() {
  const epoch = useAccountEpoch();
  const library = useLoaded(loadLibrary, `account:${epoch}`, useLibraryRevision());
  const contentFadeRef = useContentFade(library.state === "loading", library.state === "ready");
  const [tab, setTab] = useState<LibraryTab>("all");
  const [query, setQuery] = useState("");
  const needle = query.trim().toLowerCase();

  const filtered = useMemo(() => {
    if (library.state !== "ready") return null;
    if (!needle) return library.value;
    const match = (title: string, subtitle: string) =>
      title.toLowerCase().includes(needle) || subtitle.toLowerCase().includes(needle);
    return {
      playlists: library.value.playlists.filter((p) => match(p.title, p.subtitle)),
      albums: library.value.albums.filter((a) => match(a.title, a.subtitle)),
      artists: library.value.artists.filter((a) => match(a.title, a.subtitle)),
    };
  }, [library, needle]);

  if (library.state === "loading") return <Loading />;
  if (library.state === "failed") {
    return (
      <div className={page.errorBox}>
        <p className={page.message}>보관함을 불러올 수 없습니다. 잠시 후 다시 시도해 주세요.</p>
        <button type="button" className={`${button.pill} ${button.quiet}`} onClick={library.retry}>
          <RefreshIcon />
          다시 시도
        </button>
      </div>
    );
  }
  const { playlists, albums, artists } = library.value;
  if (playlists.length === 0 && albums.length === 0 && artists.length === 0) {
    return <p className={page.message}>보관함이 비어 있습니다. + 버튼으로 새 플레이리스트를 만들 수 있습니다.</p>;
  }

  const showPlaylists = (tab === "all" || tab === "playlists") && (filtered?.playlists.length ?? 0) > 0;
  const showAlbums = (tab === "all" || tab === "albums") && (filtered?.albums.length ?? 0) > 0;
  const showArtists = (tab === "all" || tab === "artists") && (filtered?.artists.length ?? 0) > 0;
  const nothingMatched = !showPlaylists && !showAlbums && !showArtists;

  return (
    <div ref={contentFadeRef}>
      <div className={page.toolbar}>
        <div className={page.sortGroup} role="tablist" aria-label="보관함 분류">
          {TABS.map((item) => (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={tab === item.id}
              className={tab === item.id ? `${page.chip} ${page.chipActive}` : page.chip}
              onClick={() => setTab(item.id)}
            >
              {item.label}
            </button>
          ))}
        </div>
        <div className={page.filterField}>
          <SearchIcon className={page.filterIcon} />
          <input
            type="text"
            className={page.filterInput}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder="보관함 내 검색"
            aria-label="보관함 내 검색"
            autoComplete="off"
            spellCheck={false}
          />
          {query ? (
            <button
              type="button"
              className={`${button.icon} ${button.muted} ${page.filterClear}`}
              aria-label="필터 지우기"
              onClick={() => setQuery("")}
            >
              <CloseIcon />
            </button>
          ) : null}
        </div>
      </div>
      {nothingMatched ? (
        <p className={page.message}>
          {needle ? `‘${query.trim()}’와 일치하는 항목이 없습니다.` : "이 분류에 저장된 항목이 없습니다."}
        </p>
      ) : (
        <>
          {showPlaylists ? (
            <Section title="플레이리스트">
              <PlaylistRows playlists={filtered!.playlists} />
            </Section>
          ) : null}
          {showAlbums ? <Shelf title="앨범" cards={filtered!.albums} grid={tab === "albums"} /> : null}
          {showArtists ? <Shelf title="아티스트" cards={filtered!.artists} grid={tab === "artists"} /> : null}
        </>
      )}
    </div>
  );
}

type CreatePlace = {
  left: number;
  top: number;
  size: number;
};

function NewPlaylist() {
  const menu = useMenu("input");
  const { open, setOpen, rootRef, buttonRef, menuId } = menu;
  const floating = useFloating(menu, true);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<CreatePlace | null>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef, floatingRef: rootRef, session: floating.session });

  const togglePanel = () => {
    if (open) {
      setOpen(false);
      return;
    }
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    const size = trigger.offsetWidth;
    setPlace({
      left: rect.left + (rect.width - size) / 2,
      top: rect.top + (rect.height - size) / 2,
      size,
    });
    floating.show(trigger, trigger);
  };

  const close = () => setOpen(false);

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={`${button.icon} ${button.filled} ${button.muted} ${topbar.menuButton} ${styles.createButton}`}
        aria-label="새 플레이리스트"
        data-tooltip=""
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={menuId}
        onClick={togglePanel}
      >
        <PlusIcon />
      </button>
      {/* 최상위 층(popover)에 띄워 PageScroll의 mask-image 바깥에서 배경 블러(backdrop-filter)가 그대로 살아 있게 한다. */}
      <div
        ref={rootRef}
        popover="manual"
        className={`${topbar.menuAnchor} ${topbar.floating}`}
        style={
          place
            ? ({
                left: place.left,
                top: place.top,
                "--trigger": `${place.size}px`,
              } as CSSProperties)
            : undefined
        }
      >
        {place ? (
          <>
            <button
              type="button"
              className={`${topbar.floatingClose} ${styles.createClose}`}
              aria-label="닫기"
              tabIndex={-1}
              hidden={!open}
              onClick={close}
            >
              <PlusIcon />
            </button>
            <div
              key={floating.session}
              ref={panelRef}
              id={menuId}
              role="dialog"
              aria-label="새 플레이리스트"
              className={`${topbar.morph} ${topbar.menu}`}
              hidden={!open}
            >
              <p className={`${topbar.menuTitle} ${topbar.reveal}`} style={revealOrder(0)} aria-hidden="true">
                새 플레이리스트
              </p>
              <div className={`${topbar.menuBox} ${topbar.reveal}`} style={revealOrder(1)}>
                <NewPlaylistForm
                  showPrivacy
                  onCreate={(name, privacy) => {
                    void createPlaylist(name, [], privacy);
                    close();
                  }}
                />
              </div>
            </div>
          </>
        ) : null}
      </div>
    </>
  );
}
