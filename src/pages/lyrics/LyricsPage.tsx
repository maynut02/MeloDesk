import { useCallback, useEffect, useRef, useState } from "react";
import button from "@/components/Button.module.css";
import { RefreshIcon } from "@/components/icons";
import { PageScroll } from "@/components/PageScroll";
import { Backdrop } from "@/components/player/Backdrop";
import { SkeletonRows, useContentFade } from "@/components/tracks/SkeletonRows";
import { SongRows } from "@/components/tracks/SongRows";
import { useTrackAnchor } from "@/components/tracks/useTrackAnchor";
import { api } from "@/lib/api";
import { useLyricsRevision } from "@/lib/lyricsPresence";
import { usePageTitle } from "@/lib/title";
import { useRefreshRevision } from "@/router";
import page from "../page.module.css";
import { loadLyricsPages, SONGS_PER_PAGE, type SongPage } from "./lyricsPages";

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
          <header className={page.top}>
            <h1 className={page.heading}>가사가 있는 곡</h1>
          </header>
          <Songs />
        </main>
      </PageScroll>
    </>
  );
}

type SongsState = {
  data?: SongPage;
  loading?: boolean;
  failed?: "more" | "refresh";
};

function Songs() {
  const revision = useLyricsRevision();
  const refresh = useRefreshRevision();
  const [songs, setSongs] = useState<SongsState>({});
  const loaded = useRef<{ revision: number; refresh: number } | null>(null);
  const depth = useRef(SONGS_PER_PAGE);
  const request = useRef<AbortController | null>(null);

  const load = useCallback(async (more?: SongPage) => {
    // Activity 복귀만으로는 같은 곡을 다시 조회하지 않는다. 숨긴 동안 고쳤거나 조회를 마치지 못한 경우만 갱신한다.
    const fresh = loaded.current?.revision === revision && loaded.current.refresh === refresh;
    if (!more && fresh) return;
    if (more) depth.current = more.tracks.length + SONGS_PER_PAGE;
    loaded.current = null;
    request.current?.abort();
    const task = new AbortController();
    request.current = task;
    try {
      const data = await loadLyricsPages(api.songsWithLyrics, depth.current, task.signal, fresh ? more : undefined);
      if (task.signal.aborted) return;
      loaded.current = { revision, refresh };
      setSongs({ data });
    } catch {
      if (task.signal.aborted) return;
      setSongs((current) => ({ data: current.data, failed: more ? "more" : "refresh" }));
    } finally {
      if (request.current === task) request.current = null;
    }
  }, [revision, refresh]);

  useEffect(() => {
    void load();
    return () => request.current?.abort();
  }, [load]);

  const { data, loading, failed } = songs;
  const contentFadeRef = useContentFade(!data && !failed, !!data);
  useTrackAnchor(contentFadeRef, data?.tracks);
  const fetchMoreOrRetry = () => {
    setSongs({ data, loading: true });
    void load(failed ? undefined : data);
  };

  if (!data && !failed) {
    return (
      <div aria-busy="true" aria-label="불러오는 중">
        <SkeletonRows count={6} />
      </div>
    );
  }
  if (!data || (failed && !data.total)) {
    return (
      <div className={page.errorBox}>
        <p className={page.message}>일시적인 오류가 발생했습니다. 잠시 후 다시 시도해 주세요.</p>
        <button type="button" className={`${button.pill} ${button.quiet}`} onClick={fetchMoreOrRetry}>
          <RefreshIcon />
          다시 시도
        </button>
      </div>
    );
  }
  const { total, tracks } = data;
  if (!total) return <p className={page.message}>가사가 있는 곡이 없습니다.</p>;
  return (
    <div ref={contentFadeRef}>
      <p className={page.message} role="status">전체 {total.toLocaleString("ko-KR")}곡 중 {tracks.length.toLocaleString("ko-KR")}곡 표시</p>
      <SongRows tracks={tracks} label="가사가 있는 곡" withLyrics />
      {(tracks.length < total || failed || loading) && (
        <div className={page.errorBox}>
          {failed && (
            <p className={page.message} role="alert">
              {failed === "more" ? "다음 곡을 불러오지 못했습니다." : "가사 목록을 새로 불러오지 못했습니다."}
            </p>
          )}
          <button type="button" className={`${button.pill} ${button.quiet}`} onClick={fetchMoreOrRetry} disabled={loading}>
            {loading ? "불러오는 중…" : failed ? "다시 시도" : "더 불러오기"}
          </button>
        </div>
      )}
    </div>
  );
}
