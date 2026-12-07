import button from "@/components/Button.module.css";
import { RefreshIcon } from "@/components/icons";
import { PageScroll } from "@/components/PageScroll";
import { Backdrop } from "@/components/player/Backdrop";
import { SkeletonRows, useContentFade } from "@/components/tracks/SkeletonRows";
import { SongRows } from "@/components/tracks/SongRows";
import { api } from "@/lib/api";
import { useLyricsRevision } from "@/lib/lyricsPresence";
import { usePageTitle } from "@/lib/title";
import { useLoaded } from "@/lib/useLoaded";
import page from "../page.module.css";
import styles from "../search/search.module.css";

/** 한 번에 보이는 곡 수. 곡마다 제목을 YouTube에서 받으므로 끝없이 늘리지 않는다. */
const MAX_SONGS = 200;

const loadSongs = () => api.songsWithLyrics(MAX_SONGS);

/**
 * 가사가 저장된 곡의 목록(/lyrics). 최근에 저장하거나 고친 곡부터다. 화면의 짜임은 검색 결과 화면과 같다.
 * 재생 패널에서 가사를 저장하면 새로 받는다.
 */
export function LyricsPage() {
  usePageTitle("가사가 있는 곡");
  return (
    <>
      {/* 배경은 스크롤 칸 밖에 둔다. 안에 두면 스크롤 칸의 위아래 끝 흐림(마스크)이 배경(고정 위치)까지 자르고 흐린다. */}
      <Backdrop />
      <PageScroll>
        <main className={page.main}>
          <h1 className={`${page.heading} ${styles.heading}`}>가사가 있는 곡</h1>
          <Songs />
        </main>
      </PageScroll>
    </>
  );
}

function Songs() {
  const songs = useLoaded(loadSongs, "", useLyricsRevision());
  const contentFadeRef = useContentFade(songs.state === "loading", songs.state === "ready");
  if (songs.state === "loading") {
    return (
      <div aria-busy="true" aria-label="불러오는 중">
        <SkeletonRows count={6} />
      </div>
    );
  }
  if (songs.state === "failed") {
    return (
      <div className={page.errorBox}>
        <p className={page.message}>일시적인 오류가 발생했습니다. 잠시 후 다시 시도해 주세요.</p>
        <button type="button" className={`${button.pill} ${button.quiet}`} onClick={songs.retry}>
          <RefreshIcon />
          다시 시도
        </button>
      </div>
    );
  }
  if (songs.value.length === 0) {
    return <p className={page.message}>가사가 있는 곡이 없습니다.</p>;
  }
  return (
    <div ref={contentFadeRef}>
      <SongRows tracks={songs.value} label="가사가 있는 곡" />
    </div>
  );
}
