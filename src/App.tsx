import { lazy, Suspense, type ReactNode } from "react";
import { AiSettingsDialog } from "@/components/AiSettingsDialog";
import { LyricsRestoreDialog } from "@/components/LyricsRestoreDialog";
import { Backdrop } from "@/components/player/Backdrop";
import { NowPlayingProvider, PageLayer } from "@/components/player/NowPlaying";
import { QueueDock } from "@/components/player/QueuePanel";
import { NavPanel } from "@/components/side/NavPanel";
import { ShortcutDialog } from "@/components/ShortcutDialog";
import { ToastLayer } from "@/components/Toast";
import { TooltipLayer } from "@/components/Tooltip";
import { AppTopBar } from "@/components/topbar/AppTopBar";
import { EXPLORE_BROWSE_ID } from "@/lib/music";
import { browsePage, EXPLORE_HREF, HISTORY_HREF, LIBRARY_HREF, LYRICS_HREF, musicPage, playVideoId } from "@/lib/routes";
import { MAX_QUERY_LENGTH } from "@/lib/search";
import { HomePage } from "@/pages/home/HomePage";
import { PageOutlet } from "@/router";

const HistoryPage = lazy(() => import("@/pages/history/HistoryPage").then((mod) => ({ default: mod.HistoryPage })));
const LibraryPage = lazy(() => import("@/pages/library/LibraryPage").then((mod) => ({ default: mod.LibraryPage })));
const LyricsPage = lazy(() => import("@/pages/lyrics/LyricsPage").then((mod) => ({ default: mod.LyricsPage })));
const ArtistPage = lazy(() => import("@/pages/music/ArtistPage").then((mod) => ({ default: mod.ArtistPage })));
const BrowsePage = lazy(() => import("@/pages/music/BrowsePage").then((mod) => ({ default: mod.BrowsePage })));
const CollectionPage = lazy(() =>
  import("@/pages/music/CollectionPage").then((mod) => ({ default: mod.CollectionPage })),
);
const NotFoundPage = lazy(() => import("@/pages/NotFoundPage").then((mod) => ({ default: mod.NotFoundPage })));
const PlayPage = lazy(() => import("@/pages/play/PlayPage").then((mod) => ({ default: mod.PlayPage })));
const SearchPage = lazy(() => import("@/pages/search/SearchPage").then((mod) => ({ default: mod.SearchPage })));

const PAGE_FALLBACK = <Backdrop />;

function lazyPage(node: ReactNode): ReactNode {
  return <Suspense fallback={PAGE_FALLBACK}>{node}</Suspense>;
}

/** 주소에 맞는 페이지 */
function renderPage(url: URL): ReactNode {
  const path = url.pathname;
  if (path === "/") return <HomePage />;
  if (path === "/search") {
    const query = url.searchParams.get("q")?.trim().slice(0, MAX_QUERY_LENGTH) ?? "";
    return lazyPage(<SearchPage query={query} songsOnly={url.searchParams.get("only") === "songs"} />);
  }
  if (path === EXPLORE_HREF) return lazyPage(<BrowsePage id={EXPLORE_BROWSE_ID} params="" title="둘러보기" />);
  if (path === LIBRARY_HREF) return lazyPage(<LibraryPage />);
  if (path === HISTORY_HREF) return lazyPage(<HistoryPage />);
  if (path === LYRICS_HREF) return lazyPage(<LyricsPage />);
  const videoId = playVideoId(path);
  if (videoId !== null) return lazyPage(<PlayPage videoId={videoId} />);
  const browse = browsePage(url);
  if (browse !== null) return lazyPage(<BrowsePage id={browse.id} params={browse.params} />);
  const music = musicPage(path);
  if (music === null) return lazyPage(<NotFoundPage />);
  return lazyPage(
    music.kind === "artist" ? <ArtistPage id={music.id} /> : <CollectionPage kind={music.kind} id={music.id} />,
  );
}

export function App() {
  return (
    <>
      {/* 재생 패널과 위쪽 막대는 페이지를 옮겨도 남아 있어야 하므로 페이지 밖인 여기에 둔다. */}
      <NowPlayingProvider>
        <AppTopBar />
        <LyricsRestoreDialog />
        {/* 창 옆에 고정하는 패널(메뉴, 현재 재생목록)은 페이지와 함께 펼친 재생 패널에 덮인다. */}
        <PageLayer>
          <PageOutlet render={renderPage} />
          <NavPanel />
          <QueueDock />
        </PageLayer>
      </NowPlayingProvider>
      <ShortcutDialog />
      <AiSettingsDialog />
      <TooltipLayer />
      <ToastLayer />
    </>
  );
}
