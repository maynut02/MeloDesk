import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import button from "@/components/Button.module.css";
import { ChevronLeftIcon, ChevronRightIcon, PlayIcon } from "@/components/icons";
import { PlayingBars } from "@/components/player/PlayingBars";
import { useNowPlaying, usePlayingState } from "@/components/player/nowPlayingContext";
import scrollFade from "@/components/ScrollFade.module.css";
import { Section, SectionMore } from "@/components/Section";
import skeleton from "@/components/Skeleton.module.css";
import { TrackMenu, type TrackMenuHandle } from "@/components/tracks/TrackMenu";
import { loadCollection } from "@/lib/library";
import { prefersReducedMotion } from "@/lib/motion";
import type { MusicCard, ShelfMore } from "@/lib/music";
import { browseHref, moreHref, musicHref } from "@/lib/routes";
import type { Track } from "@/lib/song";
import { useHorizontalDrag } from "@/lib/useDragScroll";
import { smallThumbnailUrl } from "@/lib/youtube";
import { Link } from "@/router";
import { ArtistMenu, type ArtistMenuHandle } from "./ArtistMenu";
import { CollectionMenu, type CollectionMenuHandle } from "./CollectionMenu";
import { Cover } from "./Cover";
import styles from "./Shelf.module.css";

type Props = {
  /** 묶음의 이름. 이름 없는 묶음(둘러보기 맨 위의 버튼들)은 빈 글자다. */
  title: string;
  cards: readonly MusicCard[];
  /** 묶음 전체를 보는 화면. 있으면 윗줄에 "모두 보기"가 생긴다. */
  more?: ShelfMore | null;
  /** 옆으로 넘기는 한 줄 대신 여러 줄로 다 펼친다(아티스트의 앨범 전체, 분위기·장르). */
  grid?: boolean;
};

/** 놓은 뒤 더 미끄러지는 정도: 놓을 때의 빠르기(px/ms)에 곱한 거리만큼 더 간다. */
const GLIDE_MS = 280;

/**
 * 줄을 `left` 가까이로 넘긴다. 카드가 잘린 채 서지 않도록, 그 자리에서 가장 가까운 "카드가 줄의 처음에 맞는 자리"에 선다.
 * 화살표 버튼과 잡아 끌기가 함께 쓴다. 터치패드·휠로 넘길 때는 손을 그대로 따른다(잘린 끝은 흐려져 있다).
 */
function settle(row: HTMLUListElement, left: number): void {
  const first = row.firstElementChild?.getBoundingClientRect().left ?? 0;
  const max = row.scrollWidth - row.clientWidth;
  let stop = 0;
  for (const card of row.children) {
    // 첫 카드가 처음에 맞는 자리가 0이므로, 첫 카드와의 거리가 곧 그 카드의 자리다. 끝에서는 더 넘어가지 못한다.
    const at = Math.min(max, card.getBoundingClientRect().left - first);
    if (Math.abs(at - left) < Math.abs(stop - left)) stop = at;
  }
  const smooth = !prefersReducedMotion();
  row.scrollTo({ left: stop, behavior: smooth ? "smooth" : "instant" });
}

type EntityCard = Exclude<MusicCard, { kind: "browse" | "song" }>;
type BrowseCard = Extract<MusicCard, { kind: "browse" }>;

/**
 * 이름이 붙은 카드 한 줄(홈의 추천, 검색 결과의 앨범, 아티스트 화면의 묶음). 옆으로 넘겨 본다: 터치패드·Shift+휠이나 윗줄의 화살표 버튼,
 * 마우스로 줄을 잡아 끌기. `grid`면 넘기지 않고 여러 줄로 다 펼친다.
 * 곡 카드는 누르면 검색 결과에서처럼 그 곡 하나로 현재 재생목록을 새로 시작하고(YouTube Music과 같다), 오른쪽 클릭하면 곡 메뉴가 열린다.
 * 앨범·아티스트·플레이리스트 카드는 그 화면으로 간다. 앨범·플레이리스트 카드는 오른쪽 클릭하면 그것의 메뉴(CollectionMenu)가 열린다.
 * 그림 없이 이름만 있는 카드(둘러보기의 "차트", 분위기·장르)는 카드를 모아 보이는 화면으로 간다.
 */
export const Shelf = memo(function Shelf({ title, cards, more = null, grid = false }: Props) {
  const { play, playTracks } = useNowPlaying();
  const rowRef = useRef<HTMLUListElement>(null);
  const dragScroll = useHorizontalDrag(rowRef, { glideMs: GLIDE_MS, onSettle: settle });
  const menuRef = useRef<TrackMenuHandle>(null);
  const collectionMenuRef = useRef<CollectionMenuHandle>(null);
  const artistMenuRef = useRef<ArtistMenuHandle>(null);
  const [quickBusyKey, setQuickBusyKey] = useState<string | null>(null);
  const quickBusyRef = useRef<string | null>(null);
  /** 줄이 처음·끝에 닿아 있는지. 그쪽 화살표를 끈다. */
  const [edges, setEdges] = useState({ start: true, end: true });
  const edgesRef = useRef(edges);

  // 이 묶음에 실제로 포함된 카드 종류의 메뉴만 올려, 열릴 수 없는 빈 popover와 훅을 생략한다.
  const menuKinds = useMemo(() => {
    let song = false;
    let artist = false;
    let collection = false;
    for (const card of cards) {
      if (card.kind === "song") song = true;
      else if (card.kind === "artist") artist = true;
      else if (card.kind === "album" || card.kind === "playlist") collection = true;
      if (song && artist && collection) break;
    }
    return { song, artist, collection };
  }, [cards]);

  const measureFrameRef = useRef(0);
  const measure = useCallback(() => {
    const row = rowRef.current;
    if (!row) return;
    const start = row.scrollLeft <= 1;
    const end = row.scrollLeft + row.clientWidth >= row.scrollWidth - 1;
    if (edgesRef.current.start === start && edgesRef.current.end === end) return;
    const next = { start, end };
    edgesRef.current = next;
    setEdges(next);
  }, []);

  const scheduleMeasure = useCallback(() => {
    if (measureFrameRef.current !== 0) return;
    measureFrameRef.current = window.requestAnimationFrame(() => {
      measureFrameRef.current = 0;
      measure();
    });
  }, [measure]);

  useEffect(() => {
    const row = rowRef.current;
    if (grid || !row) return;
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(row);
    return () => {
      observer.disconnect();
      if (measureFrameRef.current !== 0) {
        window.cancelAnimationFrame(measureFrameRef.current);
        measureFrameRef.current = 0;
      }
    };
  }, [grid, measure, cards]);

  const handlePlaySong = useCallback((track: Track) => play(track.videoId, track), [play]);
  const handleSongMenu = useCallback((track: Track, point: { x: number; y: number }) => {
    menuRef.current?.open(track, point);
  }, []);
  const handleEntityMenu = useCallback((card: EntityCard, point: { x: number; y: number }) => {
    if (card.kind === "artist") {
      artistMenuRef.current?.open({ id: card.id, title: card.title }, point);
    } else {
      collectionMenuRef.current?.open({ kind: card.kind, id: card.id, title: card.title }, point);
    }
  }, []);
  const handleQuickPlay = useCallback(
    (kind: "album" | "playlist", id: string, cardKey: string) => {
      if (quickBusyRef.current === cardKey) return;
      quickBusyRef.current = cardKey;
      setQuickBusyKey(cardKey);
      void loadCollection(kind, id)
        .then((collection) => {
          if (collection && collection.tracks.length > 0) playTracks(collection.tracks, 0);
        })
        .finally(() => {
          if (quickBusyRef.current === cardKey) quickBusyRef.current = null;
          setQuickBusyKey((cur) => (cur === cardKey ? null : cur));
        });
    },
    [playTracks],
  );

  const turn = (direction: 1 | -1) => {
    const row = rowRef.current;
    if (row) settle(row, row.scrollLeft + direction * row.clientWidth * 0.85);
  };

  // 카드가 한 줄에 다 들어가면 넘길 것이 없다.
  const turnable = !grid && !(edges.start && edges.end);

  return (
    <Section
      title={title}
      action={
        more || turnable ? (
          <div className={styles.actions}>
            {more ? <SectionMore title={title} href={moreHref(more)} /> : null}
            {turnable ? (
              <div className={styles.nav}>
                <button type="button" className={`${button.icon} ${button.filled} ${styles.navButton}`} aria-label={`${title} 이전`} disabled={edges.start} onClick={() => turn(-1)}>
                  <ChevronLeftIcon />
                </button>
                <button type="button" className={`${button.icon} ${button.filled} ${styles.navButton}`} aria-label={`${title} 다음`} disabled={edges.end} onClick={() => turn(1)}>
                  <ChevronRightIcon />
                </button>
              </div>
            ) : null}
          </div>
        ) : undefined
      }
    >
      {/* 다 펼친 목록은 화면 밖의 것을 건너뛰는 칸(.shelf)으로 감싸지 않는다. 통째로 한 덩어리라 건너뛸 것이 없다. */}
      <div className={grid ? undefined : styles.shelf}>
        <ul
          ref={rowRef}
          className={grid ? styles.grid : `${styles.row} ${scrollFade.sides}`}
          onScroll={grid ? undefined : scheduleMeasure}
          {...(grid ? undefined : dragScroll)}
        >
          {cards.map((card) => {
            if (card.kind === "browse") {
              return <BrowseTile key={`browse:${card.id}:${card.params}`} card={card} />;
            }
            if (card.kind !== "song") {
              const cardKey = `${card.kind}:${card.id}`;
              return (
                <CollectionCard
                  key={cardKey}
                  card={card}
                  cardKey={cardKey}
                  busy={quickBusyKey === cardKey}
                  onMenu={handleEntityMenu}
                  onQuickPlay={handleQuickPlay}
                />
              );
            }
            const { track } = card;
            return (
              <li key={`song:${track.videoId}`}>
                <SongCard track={track} onPlay={handlePlaySong} onMenu={handleSongMenu} />
              </li>
            );
          })}
        </ul>
      </div>
      {menuKinds.song ? <TrackMenu ref={menuRef} /> : null}
      {menuKinds.collection ? <CollectionMenu ref={collectionMenuRef} /> : null}
      {menuKinds.artist ? <ArtistMenu ref={artistMenuRef} /> : null}
    </Section>
  );
});

const BrowseTile = memo(function BrowseTile({ card }: { card: BrowseCard }) {
  return (
    <li>
      <Link href={browseHref(card)} className={styles.tile}>
        <span className={styles.tileLabel}>{card.title}</span>
      </Link>
    </li>
  );
});

const CollectionCard = memo(function CollectionCard({
  card,
  cardKey,
  busy,
  onMenu,
  onQuickPlay,
}: {
  card: EntityCard;
  cardKey: string;
  busy: boolean;
  onMenu: (card: EntityCard, point: { x: number; y: number }) => void;
  onQuickPlay: (kind: "album" | "playlist", id: string, cardKey: string) => void;
}) {
  const { kind, id } = card;
  return (
    <li
      className={styles.cardWrap}
      onContextMenu={(event) => {
        event.preventDefault();
        onMenu(card, { x: event.clientX, y: event.clientY });
      }}
    >
      <Link href={musicHref(card)} className={styles.card}>
        <Cover src={card.thumbnail} round={kind === "artist"} className={styles.art} />
        <span className={styles.title}>{card.title}</span>
        {card.subtitle ? <span className={styles.subtitle}>{card.subtitle}</span> : null}
      </Link>
      {kind !== "artist" ? (
        <span className={styles.artActionBox}>
          <button
            type="button"
            className={`${button.icon} ${styles.quickPlay}`}
            aria-label={`${card.title} 바로 재생`}
            data-tooltip="재생"
            disabled={busy}
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              onQuickPlay(kind, id, cardKey);
            }}
          >
            <PlayIcon />
          </button>
        </span>
      ) : null}
    </li>
  );
});

type SongCardProps = {
  track: Track;
  onPlay: (track: Track) => void;
  /** 카드를 오른쪽 클릭했다(화면 좌표). */
  onMenu: (track: Track, point: { x: number; y: number }) => void;
};

/** 곡 카드. 지금 곡이면 앨범아트에 표시를 덮는다. 지금 곡인지는 카드가 직접 읽어, 곡이 바뀌어도 그 카드만 다시 그린다. */
const SongCard = memo(function SongCard({ track, onPlay, onMenu }: SongCardProps) {
  const playing = usePlayingState(track.videoId);
  return (
    <button
      type="button"
      className={styles.card}
      aria-current={playing === null ? undefined : "true"}
      onClick={() => onPlay(track)}
      onContextMenu={(event) => {
        event.preventDefault();
        onMenu(track, { x: event.clientX, y: event.clientY });
      }}
    >
      <span className={styles.art}>
        <img src={smallThumbnailUrl(track.videoId)} alt="" loading="lazy" decoding="async" draggable={false} />
        {playing === null ? null : <PlayingBars playing={playing} />}
      </span>
      <span className={styles.title}>{track.title}</span>
      {track.artist ? <span className={styles.subtitle}>{track.artist}</span> : null}
    </button>
  );
});

const SHELF_SKELETON_HEADINGS = ["7.5rem", "11.5rem", "9.25rem"] as const;
const SKELETON_TITLE_WIDTHS = ["74%", "88%", "66%", "82%", "70%", "84%", "64%", "78%"] as const;
const SKELETON_SUBTITLE_WIDTHS = ["48%", "60%", "44%", "54%", "46%", "58%", "42%", "52%"] as const;

/** 묶음들을 받는 동안 화면에 보이는 것: 묶음 셋의 자리(홈, 둘러보기). */
export function ShelvesSkeleton() {
  return (
    <div aria-busy="true" aria-label="불러오는 중">
      {SHELF_SKELETON_HEADINGS.map((headingWidth, index) => (
        <ShelfSkeleton key={index} headingWidth={headingWidth} variant={index} />
      ))}
    </div>
  );
}

/** 묶음을 받는 동안 그 자리에 보이는 것: 제목·넘김 버튼 줄과 실제 카드 높이(표지 + 제목 + 부제)에 맞춘 자리 표시. */
export function ShelfSkeleton({
  grid = false,
  round = false,
  headingWidth = "9rem",
  variant = 0,
}: {
  grid?: boolean;
  round?: boolean;
  headingWidth?: string;
  variant?: number;
} = {}) {
  const count = grid ? 10 : SKELETON_TITLE_WIDTHS.length;
  return (
    <div className={styles.skeleton} aria-hidden="true">
      <div className={styles.skeletonTop}>
        <span className={`${skeleton.block} ${styles.skeletonHeading}`} style={{ width: headingWidth }} />
        {!grid ? (
          <span className={styles.skeletonNav}>
            <span className={`${skeleton.block} ${skeleton.subtle} ${styles.skeletonNavButton}`} />
            <span className={`${skeleton.block} ${skeleton.subtle} ${styles.skeletonNavButton}`} />
          </span>
        ) : null}
      </div>
      <div className={grid ? styles.grid : styles.skeletonRow}>
        {Array.from({ length: count }, (_, index) => {
          const patternIndex = (index + variant * 2) % SKELETON_TITLE_WIDTHS.length;
          return (
            <div key={index} className={styles.skeletonCard}>
              <span
                className={
                  round
                    ? `${skeleton.block} ${styles.skeletonArt} ${styles.skeletonArtRound}`
                    : `${skeleton.block} ${styles.skeletonArt}`
                }
              />
              <span
                className={`${skeleton.block} ${styles.skeletonTitle}`}
                style={{ width: SKELETON_TITLE_WIDTHS[patternIndex] }}
              />
              <span
                className={`${skeleton.block} ${skeleton.subtle} ${styles.skeletonSubtitle}`}
                style={{ width: SKELETON_SUBTITLE_WIDTHS[patternIndex] }}
              />
            </div>
          );
        })}
      </div>
    </div>
  );
}
