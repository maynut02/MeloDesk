import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import button from "@/components/Button.module.css";
import { RefreshIcon } from "@/components/icons";
import { ConnectNotice } from "@/components/music/ConnectNotice";
import { Shelf, ShelfSkeleton, ShelvesSkeleton } from "@/components/music/Shelf";
import { PageScroll, PAGE_SCROLL_SELECTOR } from "@/components/PageScroll";
import { Backdrop } from "@/components/player/Backdrop";
import scrollFade from "@/components/ScrollFade.module.css";
import skeleton from "@/components/Skeleton.module.css";
import { useContentFade } from "@/components/tracks/SkeletonRows";
import { useAccountStatus } from "@/lib/account";
import { api } from "@/lib/api";
import { useAccountEpoch, useLibraryRevision } from "@/lib/library";
import type { HomeChip, MusicCard, MusicHome, MusicShelf } from "@/lib/music";
import { APP_TITLE, usePageTitle } from "@/lib/title";
import { useHorizontalDrag } from "@/lib/useDragScroll";
import { useLoaded } from "@/lib/useLoaded";
import page from "../page.module.css";

const loadHome = (params: string) => api.musicHome(params || undefined);
const MAX_HOME_PAGES = 4;
const EMPTY_CHIPS: readonly HomeChip[] = [];
const EMPTY_SHELVES: readonly MusicShelf[] = [];
const CHIP_SKELETON_WIDTHS = [
  "3.75rem",
  "3.5rem",
  "5.5rem",
  "3.5rem",
  "3.5rem",
  "5.75rem",
  "4.75rem",
  "3.5rem",
  "4.25rem",
  "3.5rem",
] as const;

type PaginationState = {
  base: MusicHome | null;
  extraShelves: MusicShelf[];
  continuation: string | null;
  pageCount: number;
  loadingMore: boolean;
  moreFailed: boolean;
};

function sameChips(a: readonly HomeChip[], b: readonly HomeChip[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i].label !== b[i].label || a[i].params !== b[i].params || a[i].selected !== b[i].selected) return false;
  }
  return true;
}

function cardIdentity(card: MusicCard): string {
  if (card.kind === "song") return `song:${card.track.videoId}`;
  if (card.kind === "browse") return `browse:${card.id}:${card.params}`;
  return `${card.kind}:${card.id}`;
}

function shelfIdentity(shelf: MusicShelf): string {
  const first = shelf.cards[0] ? cardIdentity(shelf.cards[0]) : "";
  const last = shelf.cards.length > 1 ? cardIdentity(shelf.cards[shelf.cards.length - 1]) : "";
  return `${shelf.title}\0${shelf.cards.length}\0${first}\0${last}`;
}

function uniqueNewShelves(existing: readonly MusicShelf[], incoming: readonly MusicShelf[]): MusicShelf[] {
  const seen = new Set<string>();
  for (const shelf of existing) seen.add(shelfIdentity(shelf));
  const added: MusicShelf[] = [];
  for (const shelf of incoming) {
    if (shelf.cards.length === 0) continue;
    const key = shelfIdentity(shelf);
    if (seen.has(key)) continue;
    seen.add(key);
    added.push(shelf);
  }
  return added;
}

/**
 * 첫 화면. 연결한 계정의 YouTube Music 홈 추천(분위기·활동 필터 칩, 다시 듣기, 빠른 선곡, 맞춤 추천 앨범 등)을 묶음째 보인다.
 * 계정을 연결하지 않았으면 YouTube Music이 추천을 주지 않아 연결을 권한다. 곡 검색은 모든 화면이 함께 쓰는 위쪽 막대에서 한다(AppTopBar).
 */
export function HomePage() {
  usePageTitle(APP_TITLE);
  const account = useAccountStatus();
  return (
    <>
      <Backdrop />
      <PageScroll>
        <main className={page.main}>
          {account?.connected === false ? (
            <ConnectNotice>
              Google 계정을 연결하면 추천 음악과 보관함이 표시되고 음악을 재생할 수 있습니다.
            </ConnectNotice>
          ) : (
            <Feed connected={account?.connected === true} />
          )}
        </main>
      </PageScroll>
    </>
  );
}

/** 초기 로딩 중 분위기·활동 칩 줄(2.25rem 높이 + 1.5rem 아래 여백 = 60px)을 예약해 선반이 아래로 밀리지 않게 한다. */
function ChipsSkeleton() {
  return (
    <div className={page.chipsSkeleton} aria-hidden="true">
      {CHIP_SKELETON_WIDTHS.map((width, index) => (
        <span
          key={index}
          className={`${skeleton.block} ${page.chipSkeleton}`}
          style={{ width }}
        />
      ))}
    </div>
  );
}

function Feed({ connected }: { connected: boolean }) {
  const epoch = useAccountEpoch();
  if (connected) return <Shelves key={epoch} />;
  return (
    <>
      <ChipsSkeleton />
      <ShelvesSkeleton />
    </>
  );
}

function Shelves() {
  const [chipParams, setChipParams] = useState("");
  const [cachedChips, setCachedChips] = useState<readonly HomeChip[]>(EMPTY_CHIPS);
  const chipsRef = useRef<HTMLDivElement>(null);
  const sentinelRef = useRef<HTMLDivElement>(null);
  const drag = useHorizontalDrag(chipsRef);
  const home = useLoaded(loadHome, chipParams, useLibraryRevision());
  const shelvesFadeRef = useContentFade(home.state === "loading", home.state === "ready");
  const chipsFadeRef = useContentFade(
    home.state === "loading" && cachedChips.length === 0,
    cachedChips.length > 0 || (home.state === "ready" && home.value.chips.length > 0),
  );

  const baseHome = home.state === "ready" ? home.value : null;

  const baseContinuation =
    baseHome && typeof baseHome.continuation === "string" && baseHome.continuation.length > 0
      ? baseHome.continuation
      : null;

  const [pagination, setPagination] = useState<PaginationState>({
    base: null,
    extraShelves: [],
    continuation: null,
    pageCount: 1,
    loadingMore: false,
    moreFailed: false,
  });

  const activePagination = baseHome !== null && pagination.base === baseHome ? pagination : null;
  const extraShelves = activePagination ? activePagination.extraShelves : EMPTY_SHELVES;
  const continuation = activePagination ? activePagination.continuation : baseContinuation;
  const pageCount = activePagination ? activePagination.pageCount : 1;
  const loadingMore = activePagination ? activePagination.loadingMore : false;
  const moreFailed = activePagination ? activePagination.moreFailed : false;

  const moreGenRef = useRef(0);
  const moreInFlightRef = useRef(false);
  useEffect(() => {
    moreGenRef.current += 1;
    moreInFlightRef.current = false;
    return () => {
      moreGenRef.current += 1;
      moreInFlightRef.current = false;
    };
  }, [baseHome]);

  const allShelves = useMemo(
    () => (baseHome ? (extraShelves.length > 0 ? [...baseHome.shelves, ...extraShelves] : baseHome.shelves) : EMPTY_SHELVES),
    [baseHome, extraShelves],
  );

  const hasMore = continuation !== null && pageCount < MAX_HOME_PAGES && allShelves.length > 0;

  const loadMore = useCallback(async () => {
    if (!baseHome || !continuation || pageCount >= MAX_HOME_PAGES || moreInFlightRef.current) return;
    const gen = moreGenRef.current;
    const targetBase = baseHome;
    const currentShelves = extraShelves.length > 0 ? [...targetBase.shelves, ...extraShelves] : targetBase.shelves;
    const nextPageCount = pageCount + 1;

    moreInFlightRef.current = true;
    setPagination({
      base: targetBase,
      extraShelves: [...extraShelves],
      continuation,
      pageCount,
      loadingMore: true,
      moreFailed: false,
    });

    try {
      const next = await api.musicHomeMore(continuation);
      if (moreGenRef.current !== gen) return;

      const added = uniqueNewShelves(currentShelves, next.shelves);
      const nextExtra = added.length > 0 ? [...extraShelves, ...added] : [...extraShelves];
      const nextContinuation =
        nextPageCount < MAX_HOME_PAGES &&
        typeof next.continuation === "string" &&
        next.continuation.length > 0 &&
        next.continuation !== continuation
          ? next.continuation
          : null;

      setPagination({
        base: targetBase,
        extraShelves: nextExtra,
        continuation: nextContinuation,
        pageCount: nextPageCount,
        loadingMore: false,
        moreFailed: false,
      });
    } catch (error) {
      console.warn("추가 홈 추천을 불러오지 못했습니다.", error);
      if (moreGenRef.current !== gen) return;
      setPagination({
        base: targetBase,
        extraShelves: [...extraShelves],
        continuation,
        pageCount,
        loadingMore: false,
        moreFailed: true,
      });
    } finally {
      if (moreGenRef.current === gen) {
        moreInFlightRef.current = false;
      }
    }
  }, [baseHome, continuation, extraShelves, pageCount]);

  useEffect(() => {
    const sentinel = sentinelRef.current;
    if (!sentinel || !hasMore || loadingMore || moreFailed) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) void loadMore();
      },
      { root: sentinel.closest(PAGE_SCROLL_SELECTOR), rootMargin: "0px 0px 600px 0px" },
    );
    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [hasMore, loadingMore, moreFailed, loadMore]);

  const incomingChips = home.state === "ready" && home.value.chips.length > 0 ? home.value.chips : null;
  const chips = incomingChips && !sameChips(incomingChips, cachedChips) ? incomingChips : cachedChips;
  if (incomingChips && !sameChips(incomingChips, cachedChips)) {
    setCachedChips(incomingChips);
  }

  const hasExactChipMatch = chipParams !== "" && chips.some((chip) => chip.params === chipParams);

  return (
    <>
      {chips.length > 0 ? (
        <div
          ref={(node) => {
            chipsRef.current = node;
            chipsFadeRef.current = node;
          }}
          className={`${page.chips} ${scrollFade.sides}`}
          role="tablist"
          aria-label="분위기 및 활동 필터"
          {...drag}
        >
          {chips.map((chip) => {
            const active =
              chipParams !== "" &&
              (hasExactChipMatch ? chip.params === chipParams : home.state === "ready" && chip.selected);
            return (
              <button
                key={chip.label}
                type="button"
                role="tab"
                aria-selected={active}
                className={active ? `${page.chip} ${page.chipActive}` : page.chip}
                onClick={() => setChipParams(active ? "" : chip.params)}
              >
                {chip.label}
              </button>
            );
          })}
        </div>
      ) : home.state === "loading" ? (
        <ChipsSkeleton />
      ) : null}
      {home.state === "loading" ? (
        <ShelvesSkeleton />
      ) : home.state === "failed" ? (
        <div className={page.errorBox}>
          <p className={page.message}>추천 음악을 불러올 수 없습니다. 잠시 후 다시 시도해 주세요.</p>
          <button type="button" className={`${button.pill} ${button.quiet}`} onClick={home.retry}>
            <RefreshIcon />
            다시 시도
          </button>
        </div>
      ) : allShelves.length === 0 ? (
        <p className={page.message}>
          {chipParams
            ? "이 분류에 표시할 음악이 없습니다. 다른 분류를 선택해 보세요."
            : "추천 음악이 없습니다. 위 검색칸에서 노래를 찾을 수 있습니다."}
        </p>
      ) : (
        <div ref={shelvesFadeRef}>
          {allShelves.map((shelf, index) => (
            <Shelf key={`${chipParams}:${index}:${shelf.title}`} title={shelf.title} cards={shelf.cards} more={shelf.more} />
          ))}
          {loadingMore ? <ShelfSkeleton variant={1} /> : null}
          {moreFailed ? (
            <div className={page.errorBox}>
              <button type="button" className={`${button.pill} ${button.quiet}`} onClick={() => void loadMore()}>
                <RefreshIcon />
                더 불러오기
              </button>
            </div>
          ) : null}
          {hasMore ? <div ref={sentinelRef} aria-hidden="true" /> : null}
        </div>
      )}
    </>
  );
}
