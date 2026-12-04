import { memo, useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import button from "@/components/Button.module.css";
import { MoreHorizontalIcon } from "@/components/icons";
import { LyricsMark } from "@/components/LyricsMark";
import { MarqueeText, useRowFlow } from "@/components/MarqueeText";
import { PAGE_SCROLL_SELECTOR } from "@/components/PageScroll";
import { PlayingBars } from "@/components/player/PlayingBars";
import { useCovered, useNowPlaying, usePlayingState, type SongPreview } from "@/components/player/nowPlayingContext";
import type { MenuOrigin } from "@/components/topbar/floatingPlace";
import { TrackMenu, type TrackMenuHandle } from "@/components/tracks/TrackMenu";
import { SkeletonRows } from "@/components/tracks/SkeletonRows";
import { api } from "@/lib/api";
import { useHasLyrics } from "@/lib/lyricsPresence";
import { playHref } from "@/lib/routes";
import { SEARCH_PAGE_SIZE, trackMeta, type SongSearchPage, type SongSearchResult, type Track } from "@/lib/song";
import { smallThumbnailUrl } from "@/lib/youtube";
import { Link } from "@/router";
import page from "../page.module.css";
import styles from "./search.module.css";

type Props = { query: string; initial: SongSearchPage };

/** 검색 결과 등장 시차 스타일(0~10줄 상한)을 미리 만들어 줄 렌더마다 객체를 새로 할당하지 않는다. */
const REVEAL_DELAY_STYLES: readonly CSSProperties[] = Array.from({ length: 11 }, (_, step) => ({
  animationDelay: `${step * 22}ms`,
}));

/**
 * 검색 결과 목록. 줄을 누르면(Enter 포함) 이 화면에 남은 채 그 곡을 재생한다(미니 플레이어).
 * 지금 곡의 줄은 썸네일에 표시를 덮는다. 목록 끝이 화면에 가까워지면 다음 묶음을 이어 불러온다.
 * 위아래 화살표로 줄을 옮겨 다니고 Enter로 재생한다. 아무것도 고르지 않은 상태에서 화살표를 누르면 첫 줄(↑는 끝 줄)부터 고른다.
 * 줄 끝의 "…" 버튼이나 줄을 오른쪽 클릭하면 곡 메뉴가 열린다(다음에 재생, 현재 재생목록에 추가, 플레이리스트에 담기).
 */
export function SearchResultList({ query, initial }: Props) {
  const { play } = useNowPlaying();
  const covered = useCovered();
  const listRef = useRef<HTMLOListElement>(null);
  const sentinelRef = useRef<HTMLDivElement>(null);
  const [results, setResults] = useState<SongSearchResult[]>(initial.results);
  const [hasMore, setHasMore] = useState(initial.hasMore);
  /** 다음에 요청할 위치. 겹친 곡을 빼고 붙여도 받은 순서를 따라간다. */
  const [nextOffset, setNextOffset] = useState(initial.results.length);
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);
  const loadingRef = useRef(false);
  const menuRef = useRef<TrackMenuHandle>(null);

  const openMenu = useCallback((track: Track, origin: MenuOrigin) => {
    menuRef.current?.open(track, origin);
  }, []);

  const loadMore = useCallback(async () => {
    if (loadingRef.current) return;
    loadingRef.current = true;
    setLoading(true);
    setFailed(false);
    try {
      const page = await api.searchSongs(query, nextOffset, SEARCH_PAGE_SIZE);
      // 받은 곡이 이미 있는 곡과 겹치면 빼고 붙인다. 다음 위치는 받은 수로 센다.
      setResults((previous) => {
        const seen = new Set<string>();
        for (const result of previous) seen.add(result.videoId);
        const added = page.results.filter((result) => !seen.has(result.videoId));
        return added.length > 0 ? [...previous, ...added] : previous;
      });
      setNextOffset(nextOffset + page.results.length);
      setHasMore(page.hasMore);
    } catch {
      setFailed(true);
    } finally {
      loadingRef.current = false;
      setLoading(false);
    }
  }, [query, nextOffset]);

  // 목록 끝 표시가 화면 아래 600px 안으로 들어오면 다음 묶음을 부른다.
  // 페이지는 자기 스크롤 칸(PageScroll) 안에서 스크롤하므로 그 칸을 기준으로 잡아야 아래 600px 여유가 먹힌다.
  useEffect(() => {
    const sentinel = sentinelRef.current;
    if (!sentinel || !hasMore || loading || failed) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) void loadMore();
      },
      { root: sentinel.closest(PAGE_SCROLL_SELECTOR), rootMargin: "0px 0px 600px 0px" },
    );
    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [hasMore, loading, failed, loadMore]);

  useEffect(() => {
    // 재생 패널이 이 화면을 덮고 있으면 화살표 키는 패널 몫이다.
    if (covered) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      const list = listRef.current;
      if (!list || event.altKey || event.ctrlKey || event.metaKey) return;
      const focused = document.activeElement;
      // 입력칸 등 다른 곳에 있을 때는 그쪽 동작을 그대로 둔다.
      if (focused && focused !== document.body && !list.contains(focused)) return;

      const links = [...list.querySelectorAll<HTMLAnchorElement>("a")];
      // 줄 끝의 버튼에 있으면 그 줄에서 이어 간다.
      const index = links.findIndex((link) => link === focused || link.parentElement?.contains(focused));
      const step = event.key === "ArrowDown" ? 1 : -1;
      const next = index === -1 ? (step === 1 ? 0 : links.length - 1) : Math.min(Math.max(index + step, 0), links.length - 1);
      event.preventDefault();
      links[next]?.focus();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [covered]);

  if (results.length === 0) return <p className={page.message}>검색 결과가 없습니다.</p>;

  return (
    <>
      <ol ref={listRef} className={styles.list}>
        {(() => {
          const seen = new Map<string, number>();
          return results.map((result, index) => {
            const occ = seen.get(result.videoId) ?? 0;
            seen.set(result.videoId, occ + 1);
            return (
              <ResultRow
                key={`${result.videoId}:${occ}`}
                result={result}
                index={index}
                onPlay={play}
                onOpenMenu={openMenu}
              />
            );
          });
        })()}
      </ol>
      {hasMore && (
        <div ref={sentinelRef} className={styles.more}>
          {failed ? (
            <button type="button" className={`${button.pill} ${button.quiet} ${styles.retry}`} onClick={() => void loadMore()}>
              검색 결과를 불러올 수 없습니다. 다시 시도
            </button>
          ) : (
            <SkeletonRows count={3} />
          )}
        </div>
      )}
      <TrackMenu ref={menuRef} />
    </>
  );
}

type RowProps = {
  result: SongSearchResult;
  index: number;
  onPlay: (videoId: string, preview: SongPreview) => void;
  /** 줄 끝의 "…" 버튼을 눌렀거나 줄을 오른쪽 클릭했다. */
  onOpenMenu: (track: Track, origin: MenuOrigin) => void;
};

/** 검색 결과 한 줄. 긴 제목은 마우스를 올리거나 키보드로 고른 줄만 흐른다. 지금 곡인지와 가사 유무는 줄이 직접 구독한다. */
const ResultRow = memo(function ResultRow({ result, index, onPlay, onOpenMenu }: RowProps) {
  const playing = usePlayingState(result.videoId);
  const hasLyrics = useHasLyrics(result.videoId, result.hasLyrics);
  const flow = useRowFlow();
  const triggerMenu = (origin: MenuOrigin) =>
    // 플레이리스트에 저장될 수 있으므로 곡 정보(Track)만 추려 넘긴다.
    onOpenMenu(
      { videoId: result.videoId, title: result.title, artist: result.artist, durationSec: result.durationSec, artTrack: result.artTrack },
      origin,
    );
  return (
    // 새로 붙은 묶음도 그 묶음의 첫 줄부터 차례로 나타나되 첫 화면 10줄까지만 시차를 둔다.
    <li
      className={`${styles.item} ${styles.reveal}`}
      style={REVEAL_DELAY_STYLES[Math.min(index % SEARCH_PAGE_SIZE, 10)]}
      onContextMenu={(event) => {
        event.preventDefault();
        triggerMenu({ x: event.clientX, y: event.clientY });
      }}
    >
      <Link
        href={playHref(result.videoId)}
        className={styles.row}
        aria-current={playing === null ? undefined : "true"}
        {...flow.handlers}
        onClick={(event) => {
          // 누르면 이 화면에 남은 채 곡만 바꾼다.
          event.preventDefault();
          onPlay(result.videoId, { title: result.title, artist: result.artist, durationSec: result.durationSec, artTrack: result.artTrack });
        }}
      >
        <span className={styles.thumbBox}>
          <img className={styles.thumb} src={smallThumbnailUrl(result.videoId)} alt="" width={56} height={56} loading="lazy" decoding="async" />
          {playing === null ? null : <PlayingBars playing={playing} />}
        </span>
        <span className={styles.text}>
          <span className={styles.title}>
            <MarqueeText text={result.title} singleLine flowing={flow.flowing} />
          </span>
          <span className={styles.meta}>
            <span className={styles.metaText}>{trackMeta(result)}</span>
            {hasLyrics ? <LyricsMark /> : null}
          </span>
        </span>
        <kbd className={styles.enterHint}>Enter</kbd>
      </Link>
      {/* 링크 안에 버튼을 넣을 수 없어 줄 위 오른쪽 끝에 겹쳐 둔다. */}
      <button
        type="button"
        className={`${button.icon} ${button.muted} ${styles.add}`}
        aria-label={`${result.title} 더보기`}
        aria-haspopup="menu"
        data-tooltip="더보기"
        onClick={(event) => triggerMenu(event.currentTarget)}
      >
        <MoreHorizontalIcon />
      </button>
    </li>
  );
});
