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
import { SkeletonRows } from "@/components/tracks/SkeletonRows";
import { SongRows } from "@/components/tracks/SongRows";
import { api } from "@/lib/api";
import { loadCollection, useAccountEpoch } from "@/lib/library";
import type { MusicSearch, MusicTopResult } from "@/lib/music";
import { musicHref, songSearchHref } from "@/lib/routes";
import { SEARCH_PAGE_SIZE, type SongSearchPage } from "@/lib/song";
import { usePageTitle } from "@/lib/title";
import { showToast } from "@/lib/toast";
import { useHorizontalDrag } from "@/lib/useDragScroll";
import { useLoaded } from "@/lib/useLoaded";
import { smallThumbnailUrl } from "@/lib/youtube";
import { Link, useRouter } from "@/router";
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
        <main className={styles.main}>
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

  if (first.state === "loading") return <ResultsSkeleton />;
  if (first.state === "failed") {
    return (
      <div className={styles.errorBox}>
        <p className={styles.message}>일시적인 오류가 발생했습니다. 잠시 후 다시 시도해 주세요.</p>
        <button type="button" className={`${button.pill} ${button.quiet}`} onClick={first.retry}>
          <RefreshIcon />
          다시 시도
        </button>
      </div>
    );
  }
  if (songsOnly) {
    return (
      <>
        <h1 className={styles.heading}>‘{query}’ 노래</h1>
        <SearchResultList key={query} query={query} initial={first.value} />
      </>
    );
  }

  return (
    <>
      <h1 className={styles.heading}>‘{query}’ 검색 결과</h1>
      <div
        ref={filtersRef}
        className={`${styles.filters} ${scrollFade.sides}`}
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
            className={filter === item.id ? `${styles.chip} ${styles.chipActive}` : styles.chip}
            onClick={() => setFilter(item.id)}
          >
            {item.label}
          </button>
        ))}
      </div>
      <FilteredResults
        query={query}
        filter={filter}
        songs={first.value}
        music={music.state === "ready" ? music.value : null}
        musicLoading={music.state === "loading"}
      />
    </>
  );
}

function FilteredResults({
  query,
  filter,
  songs,
  music,
  musicLoading,
}: {
  query: string;
  filter: SearchFilter;
  songs: SongSearchPage;
  music: MusicSearch | null;
  musicLoading: boolean;
}) {
  const topSongs = useMemo<SongSearchPage>(
    () => ({ results: songs.results.slice(0, SECTION_ROWS), hasMore: false }),
    [songs.results],
  );
  const topVideos = useMemo(() => (music ? music.videos.slice(0, SECTION_ROWS) : []), [music]);

  if (filter === "songs") {
    return <SearchResultList key={query} query={query} initial={songs} />;
  }

  if (filter === "videos") {
    if (musicLoading) return <SkeletonRows count={6} />;
    const videos = music?.videos ?? [];
    if (videos.length === 0) return <p className={styles.message}>동영상 검색 결과가 없습니다.</p>;
    return <SongRows tracks={videos} label={`‘${query}’ 동영상`} />;
  }

  if (filter === "artists") {
    if (musicLoading) return <ShelfSkeleton />;
    const artists = music?.artists ?? [];
    if (artists.length === 0) return <p className={styles.message}>아티스트 검색 결과가 없습니다.</p>;
    return <Shelf title="아티스트" cards={artists} grid />;
  }

  if (filter === "albums") {
    if (musicLoading) return <ShelfSkeleton />;
    const albums = music?.albums ?? [];
    if (albums.length === 0) return <p className={styles.message}>앨범 검색 결과가 없습니다.</p>;
    return <Shelf title="앨범" cards={albums} grid />;
  }

  if (filter === "playlists") {
    if (musicLoading) return <ShelfSkeleton />;
    const playlists = music?.playlists ?? [];
    if (playlists.length === 0) return <p className={styles.message}>플레이리스트 검색 결과가 없습니다.</p>;
    return <Shelf title="플레이리스트" cards={playlists} grid />;
  }

  const { results, hasMore } = songs;
  return (
    <>
      {music?.topResult ? <TopResultCard top={music.topResult} /> : null}
      <Section
        title="노래"
        action={results.length > SECTION_ROWS || hasMore ? <SectionMore title="노래" href={songSearchHref(query)} /> : undefined}
      >
        <SearchResultList key={query} query={query} initial={topSongs} />
      </Section>
      {musicLoading ? (
        <div className={styles.others} aria-busy="true" aria-label="검색 중">
          <ShelfSkeleton />
        </div>
      ) : music ? (
        <>
          {topVideos.length > 0 ? (
            <Section title="동영상">
              <SongRows tracks={topVideos} label={`‘${query}’ 동영상`} />
            </Section>
          ) : null}
          {music.artists.length > 0 ? <Shelf title="아티스트" cards={music.artists} /> : null}
          {music.albums.length > 0 ? <Shelf title="앨범" cards={music.albums} /> : null}
          {music.playlists.length > 0 ? <Shelf title="플레이리스트" cards={music.playlists} /> : null}
        </>
      ) : null}
    </>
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

function ResultsSkeleton() {
  return (
    <div aria-busy="true" aria-label="검색 중">
      <span className={`${styles.skeleton} ${styles.headingSkeleton}`} />
      <SkeletonRows count={6} />
    </div>
  );
}
