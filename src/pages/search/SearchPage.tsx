import { useEffect, useMemo, useRef, useState } from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import { MixIcon, PlayIcon, RefreshIcon } from "@/components/icons";
import { Cover } from "@/components/music/Cover";
import { Shelf, ShelfSkeleton } from "@/components/music/Shelf";
import { PageScroll } from "@/components/PageScroll";
import { Backdrop } from "@/components/player/Backdrop";
import { useNowPlaying } from "@/components/player/nowPlayingContext";
import scrollFade from "@/components/ScrollFade.module.css";
import { Section, SECTION_ROWS, SectionMore } from "@/components/Section";
import skeleton from "@/components/Skeleton.module.css";
import { SkeletonRows, useContentFade } from "@/components/tracks/SkeletonRows";
import { SongRows } from "@/components/tracks/SongRows";
import { api } from "@/lib/api";
import { loadCollection, useAccountEpoch } from "@/lib/library";
import type { MusicSearch, MusicTopResult } from "@/lib/music";
import { musicHref, songSearchHref } from "@/lib/routes";
import { SEARCH_PAGE_SIZE, type SongSearchPage } from "@/lib/song";
import { usePageTitle } from "@/lib/title";
import { showToast } from "@/lib/toast";
import { useHorizontalDrag } from "@/lib/useDragScroll";
import { useLoaded, type Loaded } from "@/lib/useLoaded";
import { smallThumbnailUrl } from "@/lib/youtube";
import { Link, useRouter } from "@/router";
import page from "../page.module.css";
import { SearchResultList } from "./SearchResultList";
import styles from "./search.module.css";

const EMPTY_MUSIC_RESULT: Promise<MusicSearch | null> = Promise.resolve(null);
const loadFirstPage = (query: string) => api.searchSongs(query, 0, SEARCH_PAGE_SIZE);
const loadMusic = (query: string) => (query ? api.searchMusic(query) : EMPTY_MUSIC_RESULT);

type SearchFilter = "all" | "songs" | "videos" | "artists" | "albums" | "playlists";

const FILTERS: readonly { id: SearchFilter; label: string }[] = [
  { id: "all", label: "전체" },
  { id: "songs", label: "노래" },
  { id: "videos", label: "동영상" },
  { id: "artists", label: "아티스트" },
  { id: "albums", label: "앨범" },
  { id: "playlists", label: "플레이리스트" },
];

type Props = {
  query: string;
  /** 곡만 끝까지 보는 화면(/search?q=검색어&only=songs)인지 */
  songsOnly: boolean;
};

/**
 * 검색 결과 화면(/search?q=검색어): 상단 카테고리 필터 칩, YouTube Music 상위 결과(Top Result) 카드,
 * 노래·동영상·아티스트·앨범·플레이리스트 묶음을 보여 준다.
 */
export function SearchPage({ query, songsOnly }: Props) {
  const router = useRouter();
  usePageTitle(query ? `${query} - 검색 결과` : "검색");
  useEffect(() => {
    if (!query) router.replace("/");
  }, [query, router]);
  const account = useAccountEpoch();

  return (
    <>
      <Backdrop />
      <PageScroll>
        <main className={page.main}>
          {query ? <Results key={`${account}:${query}`} query={query} songsOnly={songsOnly} /> : null}
        </main>
      </PageScroll>
    </>
  );
}

function Results({ query, songsOnly }: Props) {
  const [filter, setFilter] = useState<SearchFilter>("all");
  const filtersRef = useRef<HTMLDivElement>(null);
  const drag = useHorizontalDrag(filtersRef);
  const first = useLoaded(loadFirstPage, query);
  // songsOnly 화면에서는 동영상·아티스트·앨범·플레이리스트를 쓰지 않으므로 불필요한 music:search IPC를 보내지 않는다.
  const music = useLoaded(loadMusic, songsOnly ? "" : query);
  const songsOnlyFadeRef = useContentFade(first.state === "loading", songsOnly && first.state === "ready");

  if (songsOnly) {
    return (
      <>
        <h1 className={`${page.heading} ${styles.heading}`}>‘{query}’ 노래</h1>
        {first.state === "loading" ? (
          <div aria-busy="true" aria-label="검색 중">
            <SkeletonRows count={6} />
          </div>
        ) : first.state === "failed" ? (
          <SearchError onRetry={first.retry} />
        ) : (
          <div ref={songsOnlyFadeRef}>
            <SearchResultList key={query} query={query} initial={first.value} />
          </div>
        )}
      </>
    );
  }

  return (
    <>
      <h1 className={`${page.heading} ${styles.heading}`}>‘{query}’ 검색 결과</h1>
      <div
        ref={filtersRef}
        className={`${page.chips} ${styles.filters} ${scrollFade.sides}`}
        role="tablist"
        aria-label="검색 필터"
        {...drag}
      >
        {FILTERS.map((item) => (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={filter === item.id}
            className={filter === item.id ? `${page.chip} ${page.chipActive}` : page.chip}
            onClick={() => setFilter(item.id)}
          >
            {item.label}
          </button>
        ))}
      </div>
      <FilteredResults query={query} filter={filter} first={first} music={music} />
    </>
  );
}

function SearchError({ onRetry }: { onRetry: () => void }) {
  return (
    <div className={page.errorBox}>
      <p className={page.message}>일시적인 오류가 발생했습니다. 잠시 후 다시 시도해 주세요.</p>
      <button type="button" className={`${button.pill} ${button.quiet}`} onClick={onRetry}>
        <RefreshIcon />
        다시 시도
      </button>
    </div>
  );
}

function FilteredResults({
  query,
  filter,
  first,
  music,
}: {
  query: string;
  filter: SearchFilter;
  first: Loaded<SongSearchPage>;
  music: Loaded<MusicSearch | null>;
}) {
  const songs = first.state === "ready" ? first.value : null;
  const musicValue = music.state === "ready" ? music.value : null;
  const musicLoading = music.state === "loading";
  // 전체 탭에서는 songs와 music(상위 결과 포함)이 모두 끝날 때까지 통합 스켈레톤을 유지해,
  // 노래 목록이 먼저 뜬 뒤 TopResultCard 삽입으로 200~450px 밀려 오클릭되는 CLS를 막는다.
  const allLoading = first.state === "loading" || musicLoading;
  const allReady = filter === "all" && first.state === "ready" && !musicLoading;
  const allFadeRef = useContentFade(filter === "all" && allLoading, allReady);

  const topSongs = useMemo<SongSearchPage>(
    () => ({ results: songs ? songs.results.slice(0, SECTION_ROWS) : [], hasMore: false }),
    [songs],
  );
  const topVideos = useMemo(() => (musicValue ? musicValue.videos.slice(0, SECTION_ROWS) : []), [musicValue]);

  if (filter === "songs") {
    if (first.state === "loading") {
      return (
        <div aria-busy="true" aria-label="검색 중">
          <SkeletonRows count={6} />
        </div>
      );
    }
    if (first.state === "failed") return <SearchError onRetry={first.retry} />;
    return <SearchResultList key={query} query={query} initial={first.value} />;
  }

  if (filter === "videos") {
    if (musicLoading) {
      return (
        <div aria-busy="true" aria-label="검색 중">
          <SkeletonRows count={6} />
        </div>
      );
    }
    if (music.state === "failed") return <SearchError onRetry={music.retry} />;
    const videos = musicValue?.videos ?? [];
    if (videos.length === 0) return <p className={page.message}>동영상 검색 결과가 없습니다.</p>;
    return <SongRows tracks={videos} label={`‘${query}’ 동영상`} />;
  }

  if (filter === "artists") {
    if (musicLoading) {
      return (
        <div aria-busy="true" aria-label="검색 중">
          <ShelfSkeleton grid round headingWidth="6.5rem" />
        </div>
      );
    }
    if (music.state === "failed") return <SearchError onRetry={music.retry} />;
    const artists = musicValue?.artists ?? [];
    if (artists.length === 0) return <p className={page.message}>아티스트 검색 결과가 없습니다.</p>;
    return <Shelf title="아티스트" cards={artists} grid />;
  }

  if (filter === "albums") {
    if (musicLoading) {
      return (
        <div aria-busy="true" aria-label="검색 중">
          <ShelfSkeleton grid headingWidth="5.5rem" />
        </div>
      );
    }
    if (music.state === "failed") return <SearchError onRetry={music.retry} />;
    const albums = musicValue?.albums ?? [];
    if (albums.length === 0) return <p className={page.message}>앨범 검색 결과가 없습니다.</p>;
    return <Shelf title="앨범" cards={albums} grid />;
  }

  if (filter === "playlists") {
    if (musicLoading) {
      return (
        <div aria-busy="true" aria-label="검색 중">
          <ShelfSkeleton grid headingWidth="8rem" />
        </div>
      );
    }
    if (music.state === "failed") return <SearchError onRetry={music.retry} />;
    const playlists = musicValue?.playlists ?? [];
    if (playlists.length === 0) return <p className={page.message}>플레이리스트 검색 결과가 없습니다.</p>;
    return <Shelf title="플레이리스트" cards={playlists} grid />;
  }

  if (first.state === "failed") {
    return (
      <SearchError
        onRetry={() => {
          first.retry();
          if (music.state === "failed") music.retry();
        }}
      />
    );
  }

  if (allLoading || !songs) return <AllResultsSkeleton />;

  const { results, hasMore } = songs;
  return (
    <div ref={allFadeRef}>
      {musicValue?.topResult ? <TopResultCard top={musicValue.topResult} /> : null}
      <Section
        title="노래"
        action={results.length > SECTION_ROWS || hasMore ? <SectionMore title="노래" href={songSearchHref(query)} /> : undefined}
      >
        <SearchResultList key={query} query={query} initial={topSongs} />
      </Section>
      {musicValue ? (
        <>
          {topVideos.length > 0 ? (
            <Section title="동영상">
              <SongRows tracks={topVideos} label={`‘${query}’ 동영상`} />
            </Section>
          ) : null}
          {musicValue.artists.length > 0 ? <Shelf title="아티스트" cards={musicValue.artists} /> : null}
          {musicValue.albums.length > 0 ? <Shelf title="앨범" cards={musicValue.albums} /> : null}
          {musicValue.playlists.length > 0 ? <Shelf title="플레이리스트" cards={musicValue.playlists} /> : null}
        </>
      ) : null}
    </div>
  );
}

function TopResultCard({ top }: { top: MusicTopResult }) {
  const { play, playTracks, startMix } = useNowPlaying();
  const [busy, setBusy] = useState(false);
  const { card } = top;
  const isArtist = card.kind === "artist";
  const isSong = card.kind === "song";
  const title = isSong ? card.track.title : card.title;
  const thumb = top.thumbnail ?? (isSong ? smallThumbnailUrl(card.track.videoId) : null);

  const playPrimary = () => {
    if (isSong) {
      play(card.track.videoId, card.track);
      return;
    }
    if (card.kind === "album" || card.kind === "playlist") {
      if (busy) return;
      setBusy(true);
      void loadCollection(card.kind, card.id)
        .then((collection) => {
          if (collection && collection.tracks.length > 0) playTracks(collection.tracks, 0);
        })
        .finally(() => setBusy(false));
      return;
    }
    if (top.radioId) {
      startTopRadio();
    }
  };

  const startTopRadio = () => {
    if (isSong) {
      startMix(card.track);
      return;
    }
    if (!top.radioId || busy) return;
    setBusy(true);
    void api
      .radio(top.radioId, top.radioParams ?? "")
      .then(
        (tracks) => {
          if (tracks.length > 0) playTracks(tracks, 0);
          else showToast("믹스를 불러올 수 없습니다");
        },
        () => showToast("믹스를 불러올 수 없습니다"),
      )
      .finally(() => setBusy(false));
  };

  const subTracks = useMemo(
    () => top.subItems.filter((item) => item.kind === "song").map((item) => item.track),
    [top.subItems],
  );

  return (
    <Section title="상위 결과">
      <div className={styles.topResult}>
        <div className={styles.topHero}>
          <Cover src={thumb} round={isArtist} className={styles.topCover} />
          <div className={styles.topMeta}>
            {isSong ? (
              <p className={styles.topTitle}>{title}</p>
            ) : card.kind !== "browse" ? (
              <Link href={musicHref(card)} className={styles.topTitleLink}>
                {title}
              </Link>
            ) : (
              <p className={styles.topTitle}>{title}</p>
            )}
            {top.subtitle ? <p className={styles.topSubtitle}>{top.subtitle}</p> : null}
            <div className={styles.topActions}>
              <div className={group.group}>
                {isSong || card.kind === "album" || card.kind === "playlist" ? (
                  <button type="button" className={`${button.pill} ${button.primary}`} disabled={busy} onClick={playPrimary}>
                    <PlayIcon />
                    재생
                  </button>
                ) : null}
                {isSong || top.radioId ? (
                  <button
                    type="button"
                    className={isArtist ? `${button.pill} ${button.primary}` : button.pill}
                    disabled={busy}
                    onClick={startTopRadio}
                  >
                    <MixIcon />
                    믹스
                  </button>
                ) : null}
              </div>
            </div>
          </div>
        </div>
        {subTracks.length > 0 ? (
          <div className={styles.topSub}>
            <SongRows tracks={subTracks} label={`${title} 관련 곡`} />
          </div>
        ) : null}
      </div>
    </Section>
  );
}

function AllResultsSkeleton() {
  return (
    <div aria-busy="true" aria-label="검색 중">
      <div className={styles.skeletonSection} aria-hidden="true">
        <div className={styles.sectionTopSkeleton}>
          <span className={`${skeleton.block} ${styles.sectionHeadingSkeleton}`} />
        </div>
        <div className={styles.topResultSkeleton}>
          <div className={styles.topHero}>
            <span className={`${skeleton.block} ${styles.topCoverSkeleton}`} />
            <div className={styles.topMeta}>
              <span className={`${skeleton.block} ${styles.topTitleSkeleton}`} />
              <span className={`${skeleton.block} ${skeleton.subtle} ${styles.topSubtitleSkeleton}`} />
              <div className={styles.topActionsSkeleton}>
                <span className={`${skeleton.block} ${styles.topActionPrimary}`} />
                <span className={`${skeleton.block} ${skeleton.subtle} ${styles.topActionSecondary}`} />
              </div>
            </div>
          </div>
        </div>
      </div>
      <div className={styles.skeletonSection} aria-hidden="true">
        <div className={styles.sectionTopSkeleton}>
          <span className={`${skeleton.block} ${styles.sectionHeadingSkeleton}`} style={{ width: "4.5rem" }} />
        </div>
        <SkeletonRows count={SECTION_ROWS} />
      </div>
      <div className={styles.others}>
        <ShelfSkeleton headingWidth="7rem" variant={1} />
      </div>
    </div>
  );
}
