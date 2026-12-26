import {
  lazy,
  memo,
  Suspense,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type RefObject,
} from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import { ChevronDownIcon, LyricsIcon, PauseIcon, PlayIcon, QueueIcon, RefreshIcon, TranslationIcon } from "@/components/icons";
import { Shelf, ShelvesSkeleton } from "@/components/music/Shelf";
import scrollFade from "@/components/ScrollFade.module.css";
import { SegmentedTabs, type TabOption } from "@/components/SegmentedTabs";
import topbar from "@/components/topbar/TopBar.module.css";
import { LikeButton } from "@/components/tracks/LikeButton";
import { shouldOfferKoreanTranslation } from "@/lib/aiTranslate";
import { api } from "@/lib/api";
import { locate, nextLyricCueMs } from "@/lib/lyrics";
import { markLyricsSaved } from "@/lib/lyricsPresence";
import { prefersReducedMotion } from "@/lib/motion";
import type { BackdropColors } from "@/lib/palette";
import { playbackMessages, recoveryLabel } from "@/lib/player";
import { useLyricSize } from "@/lib/settings";
import { useNarrowPlayer } from "@/lib/sidePanels";
import type { LyricLine, Song } from "@/lib/song";
import { showToast } from "@/lib/toast";
import { useLoaded } from "@/lib/useLoaded";
import { AirPlayButton } from "./AirPlayButton";
import { Backdrop } from "./Backdrop";
import type { LyricsTab } from "./LyricsDialog";
import { LyricsView, PlainLyricsView, type LyricsViewHandle } from "./LyricsView";
import { useNowPlaying } from "./nowPlayingContext";
import { PlayerCover } from "./PlayerCover";
import { EmbeddedQueue } from "./QueuePanel";
import { QuickTranslateButton } from "./QuickTranslateButton";
import { SongMenu } from "./SongMenu";
import { Transport, VolumeControl, type TransportFlipRefs } from "./Transport";
import type { Clock } from "./usePlaybackClock";
import type { Player } from "./usePlayer";
import { useSongTrack } from "./useSongTrack";
import { useDialogMounted } from "./useSongWhileOpen";
import styles from "./SongPlayer.module.css";

const LyricsDialog = lazy(() => import("./LyricsDialog").then((mod) => ({ default: mod.LyricsDialog })));
const LyricsOffsetDialog = lazy(() =>
  import("./LyricsOffsetDialog").then((mod) => ({ default: mod.LyricsOffsetDialog })),
);
const LyricsDeleteDialog = lazy(() =>
  import("./LyricsDeleteDialog").then((mod) => ({ default: mod.LyricsDeleteDialog })),
);
const TranslationDialog = lazy(() =>
  import("./TranslationDialog").then((mod) => ({ default: mod.TranslationDialog })),
);

type DrawerTab = "queue" | "related";

const DRAWER_TABS: readonly TabOption<DrawerTab>[] = [
  { value: "queue", label: "현재 재생목록" },
  { value: "related", label: "관련 항목" },
];

const FLIP_EASING = "cubic-bezier(0.23, 1, 0.32, 1)";
const FLIP_DURATION_MS = 420;

type ClosingBox = {
  top: number;
  left: number;
  width: number;
  height: number;
};

const loadRelated = (videoId: string) => api.related(videoId);

const RelatedTab = memo(function RelatedTab({ videoId }: { videoId: string }) {
  const related = useLoaded(loadRelated, videoId);

  if (related.state === "loading") {
    return (
      <div className={`${styles.relatedScroll} ${scrollFade.fade}`}>
        <ShelvesSkeleton />
      </div>
    );
  }
  if (related.state === "failed") {
    return (
      <div className={styles.drawerEmpty}>
        <p className={styles.drawerEmptyTitle}>관련 항목을 불러올 수 없습니다</p>
        <button type="button" className={`${button.pill} ${button.quiet}`} onClick={related.retry}>
          <RefreshIcon />
          다시 시도
        </button>
      </div>
    );
  }
  if (related.value.length === 0) {
    return (
      <div className={styles.drawerEmpty}>
        <p className={styles.drawerEmptyTitle}>관련 항목이 없습니다</p>
      </div>
    );
  }
  return (
    <div className={`${styles.relatedScroll} ${scrollFade.fade}`}>
      {related.value.map((shelf, index) => (
        <Shelf key={`${videoId}:${index}:${shelf.title}`} title={shelf.title} cards={shelf.cards} more={shelf.more} />
      ))}
    </div>
  );
});

type Props = {
  song: Song;
  player: Player;
  clock: Clock;
  colors: BackdropColors | null;
  /** 재생 화면이 펼쳐져 보이는지. 접혀 있는 동안은 배경·진행 막대 GPU 애니메이션을 멈춘다. */
  active: boolean;
  /** 왼쪽 영역의 서랍(현재 재생목록 · 관련 항목)이 펼쳐져 있는지 */
  drawerOpen: boolean;
  onCollapse: () => void;
  /** 왼쪽 서랍을 여닫는다. */
  onToggleDrawer: () => void;
  /** 패널이 접힌 상태에서 단축키 Q로 재생목록을 여닫는다. */
  onToggleQueue: () => void;
};

type FlipSnapshot = {
  art: DOMRect | null;
  artRadius: number;
  meta: DOMRect | null;
  progress: DOMRect | null;
  buttons: DOMRect | null;
  teaser: DOMRect | null;
  teaserText: DOMRect | null;
  activeLyricText: DOMRect | null;
};

function findAnchorLyricEl(container: HTMLElement | null): HTMLElement | null {
  if (!container) return null;
  return (
    container.querySelector<HTMLElement>("[data-active]") ??
    container.querySelector<HTMLElement>("ol > li[data-open] + li > button") ??
    container.querySelector<HTMLElement>("ol > li > button") ??
    container.querySelector<HTMLElement>("ol > li")
  );
}

function findAnchorLyricTextEl(container: HTMLElement | null): HTMLElement | null {
  const row = findAnchorLyricEl(container);
  if (!row) return null;
  return row.querySelector<HTMLElement>("span") ?? row;
}

/**
 * YouTube Music이 주는 가사 끝에 붙는 칸: 가사의 출처와, 그 가사를 이 곡의 가사로 저장하는 버튼.
 * 저장해야 번역을 붙이고 버전 기록에 남는다(Song.musicLyrics).
 */
const MusicLyricsNote = memo(function MusicLyricsNote({
  videoId,
  lyricsVersion,
  credit,
  synced,
  onTranslate,
}: {
  videoId: string;
  lyricsVersion: number;
  credit: string;
  synced: boolean;
  onTranslate: () => void;
}) {
  const { reload } = useNowPlaying();
  const [saving, setSaving] = useState(false);

  const save = async () => {
    if (saving) return;
    setSaving(true);
    try {
      await api.saveLyrics(videoId, { source: "ytmusic" }, lyricsVersion);
      markLyricsSaved(videoId, true);
      reload(videoId);
      showToast("가사가 저장되었습니다");
    } catch (error) {
      showToast(error instanceof Error ? error.message : "저장에 실패했습니다");
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className={styles.lyricsNote}>
      <p className={styles.lyricsCredit}>
        {synced ? "YouTube Music 싱크 가사" : "YouTube Music 가사"}
        {credit ? ` (${credit})` : ""}
      </p>
      <div className={group.group}>
        <button
          type="button"
          className={`${button.pill} ${button.quiet} ${styles.addLyrics} ${styles.saveLyrics}`}
          aria-disabled={saving || undefined}
          onClick={() => void save()}
        >
          {saving ? "저장 중…" : "가사 저장"}
        </button>
        <button
          type="button"
          className={`${button.pill} ${button.quiet} ${styles.addLyrics} ${styles.saveLyrics}`}
          onClick={onTranslate}
        >
          <TranslationIcon />
          번역 추가
        </button>
      </div>
    </div>
  );
});

function areSongPlayerPropsEqual(prev: Props, next: Props): boolean {
  return (
    prev.song === next.song &&
    prev.clock === next.clock &&
    prev.colors === next.colors &&
    prev.active === next.active &&
    prev.drawerOpen === next.drawerOpen &&
    prev.onCollapse === next.onCollapse &&
    prev.onToggleDrawer === next.onToggleDrawer &&
    prev.onToggleQueue === next.onToggleQueue &&
    prev.player.playing === next.player.playing &&
    prev.player.advancing === next.player.advancing &&
    prev.player.flash === next.player.flash &&
    prev.player.clearFlash === next.player.clearFlash &&
    prev.player.durationMs === next.player.durationMs &&
    prev.player.volume === next.player.volume &&
    prev.player.muted === next.player.muted &&
    prev.player.error === next.player.error &&
    prev.player.ad === next.player.ad &&
    prev.player.readMs === next.player.readMs &&
    prev.player.readSound === next.player.readSound &&
    prev.player.togglePlay === next.player.togglePlay &&
    prev.player.seek === next.player.seek &&
    prev.player.setVolume === next.player.setVolume &&
    prev.player.toggleMute === next.player.toggleMute
  );
}

const EMPTY_LINES: readonly LyricLine[] = [];

type TeaserPosition = { index: number; live: boolean; interludeBefore: number | null };
const INITIAL_TEASER_POS: TeaserPosition = { index: -1, live: false, interludeBefore: null };

/**
 * 좁은 창(≤ 860px) 기본 플레이어 뷰 하단의 네이티브 가사 미리보기.
 * 별도 상자 없이 LyricsView와 같은 타이포그래피로 현재 줄(번역이 켜져 있으면 원문 1줄 + 번역 1줄, 없으면 원문 최대 2줄)을 보여 주고,
 * 누르면 그 줄을 기준점으로 전체 가사가 자연스럽게 펼쳐진다. 가사가 없으면 가사 추가 창을 연다.
 */
const NarrowLyricTeaser = memo(function NarrowLyricTeaser({
  teaserRef,
  lines,
  synced,
  showTranslation,
  clock,
  active,
  onOpenLyrics,
  onAddLyrics,
}: {
  teaserRef: RefObject<HTMLButtonElement | null>;
  lines: readonly LyricLine[];
  synced: boolean;
  showTranslation: boolean;
  clock: Clock;
  active: boolean;
  onOpenLyrics: () => void;
  onAddLyrics: () => void;
}) {
  const [pos, setPos] = useState<TeaserPosition>(() => {
    if (!synced || lines.length === 0) return INITIAL_TEASER_POS;
    const next = locate(lines, clock.readMs());
    return { index: next.index, live: next.live, interludeBefore: next.interludeBefore };
  });
  const posRef = useRef<TeaserPosition>(pos);

  useEffect(() => {
    if (!active || !synced || lines.length === 0) return;
    return clock.subscribeCue(
      (ms) => nextLyricCueMs(lines, ms),
      (ms) => {
        const next = locate(lines, ms);
        const prev = posRef.current;
        if (prev.index !== next.index || prev.live !== next.live || prev.interludeBefore !== next.interludeBefore) {
          posRef.current = { index: next.index, live: next.live, interludeBefore: next.interludeBefore };
          setPos(posRef.current);
        }
      },
    );
  }, [active, clock, lines, synced]);

  const firstLine = useMemo(() => lines.find((line) => line.text.trim() !== "") ?? null, [lines]);
  const hasLyrics = lines.length > 0;
  let displayLine: LyricLine | null = null;
  let displayKey = "empty";
  let isLive = false;
  let isPlain = false;

  if (hasLyrics && synced) {
    const liveLine = pos.live && lines[pos.index]?.text ? lines[pos.index] : undefined;
    const upcomingLine =
      pos.interludeBefore !== null && lines[pos.interludeBefore]?.text
        ? lines[pos.interludeBefore]
        : undefined;
    const recentLine = pos.index >= 0 && lines[pos.index]?.text ? lines[pos.index] : undefined;
    if (liveLine) {
      displayLine = liveLine;
      displayKey = `s:${pos.index}`;
      isLive = true;
    } else if (upcomingLine) {
      displayLine = upcomingLine;
      displayKey = `s:${pos.interludeBefore}`;
    } else if (recentLine) {
      displayLine = recentLine;
      displayKey = `s:${pos.index}`;
    } else if (firstLine) {
      displayLine = firstLine;
      displayKey = "s:0";
    }
  } else if (hasLyrics && firstLine) {
    displayLine = firstLine;
    displayKey = `p:${firstLine.text}`;
    isPlain = true;
  }

  const displayText = displayLine?.text ?? "등록된 가사가 없습니다";
  const displayTranslation =
    showTranslation && displayLine?.translation?.trim() ? displayLine.translation.trim() : null;

  const [swapState, setSwapState] = useState({ key: displayKey, count: 0 });
  if (swapState.key !== displayKey) {
    setSwapState({ key: displayKey, count: active ? swapState.count + 1 : 0 });
  }

  return (
    <button
      ref={teaserRef}
      type="button"
      className={styles.lyricTeaser}
      aria-label={
        hasLyrics
          ? displayTranslation
            ? `가사 펼치기: ${displayText} (${displayTranslation})`
            : `가사 펼치기: ${displayText}`
          : "등록된 가사가 없습니다. 가사 추가"
      }
      data-empty={!hasLyrics || undefined}
      data-live={isLive || undefined}
      data-plain={isPlain || undefined}
      data-translated={displayTranslation ? "" : undefined}
      data-no-sheet-drag=""
      onClick={hasLyrics ? onOpenLyrics : onAddLyrics}
    >
      <span
        key={swapState.count}
        className={styles.lyricTeaserContent}
        data-swapped={swapState.count > 0 || undefined}
      >
        <span className={styles.lyricTeaserText}>{displayText}</span>
        {displayTranslation ? (
          <span className={styles.lyricTeaserTranslation}>{displayTranslation}</span>
        ) : null}
      </span>
    </button>
  );
});

/**
 * 펼친 재생 패널의 내용:
 * - 넓은 창(> 860px): 왼쪽 플레이어(서랍 개폐 시 GPU FLIP), 오른쪽 전체 가사 2단 배치.
 * - 좁은 창(≤ 860px): 100dvh 단일 화면 고정. 기본은 플레이어 + 1줄 가사 티저, 가사/재생목록 버튼 클릭 시
 *   같은 GPU FLIP으로 상단 컨트롤러를 축소하고 아래 남은 전체 높이에 가사 또는 재생목록·관련 항목을 펼친다.
 */
export const SongPlayer = memo(function SongPlayer({
  song,
  player,
  clock,
  colors,
  active,
  drawerOpen,
  onCollapse,
  onToggleDrawer,
  onToggleQueue,
}: Props) {
  const tabsId = useId();
  const narrow = useNarrowPlayer();
  const lyricSize = useLyricSize();
  const [lyricsOpen, setLyricsOpen] = useState(false);
  const [lyricsClosingBox, setLyricsClosingBox] = useState<ClosingBox | null>(null);
  const [lyricsFadeIn, setLyricsFadeIn] = useState(false);
  if ((!active || !narrow || drawerOpen) && lyricsOpen) {
    setLyricsOpen(false);
  }
  if ((!active || !narrow || drawerOpen || lyricsOpen) && lyricsClosingBox !== null) {
    setLyricsClosingBox(null);
  }
  const lyricsClosing = lyricsClosingBox !== null;
  const compact = drawerOpen || (narrow && lyricsOpen);
  const [drawerTab, setDrawerTab] = useState<DrawerTab>("queue");
  const [drawerEnter, setDrawerEnter] = useState<"forward" | "back">();
  const [seenRelated, setSeenRelated] = useState(false);
  const [showTranslation, setShowTranslation] = useState(true);
  /** 목록 미리보기에서 여는 경우 저장된 가사와 버전을 먼저 읽는다. */
  const [lyricsEditor, setLyricsEditor] = useState<{ song: Song; tab: LyricsTab } | null>(null);
  const lyricsTab = lyricsEditor && lyricsEditor.song.lyricsVersion !== null ? lyricsEditor.tab : null;
  const [offsetOpen, setOffsetOpen] = useState(false);
  const [deleteOpen, setDeleteOpen] = useState(false);
  const [translationOpen, setTranslationOpen] = useState(false);
  const lyricsMounted = useDialogMounted(lyricsTab !== null);
  const offsetMounted = useDialogMounted(offsetOpen);
  const deleteMounted = useDialogMounted(deleteOpen);
  const translationMounted = useDialogMounted(translationOpen);

  const [shownVideoId, setShownVideoId] = useState(song.videoId);
  if (shownVideoId !== song.videoId) {
    setShownVideoId(song.videoId);
    if (lyricsEditor?.song.lyricsVersion === null) setLyricsEditor(null);
    setShowTranslation(true);
    if (lyricsClosingBox !== null) setLyricsClosingBox(null);
  }
  const lyricsHandleRef = useRef<LyricsViewHandle>(null);
  const hasTranslation = useMemo(() => song.lines.some((line) => line.translation), [song.lines]);
  const toggleTranslation = useCallback(() => {
    lyricsHandleRef.current?.captureTranslationFlip();
    setShowTranslation((value) => !value);
  }, []);
  const handleBeforeQuickTranslateReload = useCallback(() => {
    lyricsHandleRef.current?.captureTranslationFlip();
    setShowTranslation(true);
  }, []);
  const editLyrics = useCallback((tab: LyricsTab) => {
    const editor = { song, tab };
    setLyricsEditor(editor);
    if (song.lyricsVersion !== null) return;
    void api.lyricsSnapshot(song.videoId).then(({ lyricsVersion, lyrics }) => {
      const target = {
        ...song,
        lyricsVersion,
        lines: lyrics?.lines ?? song.lines,
        lyricsSynced: lyrics?.synced ?? song.lyricsSynced,
        lyricsSource: lyrics?.source,
      };
      setLyricsEditor((current) => current === editor ? { song: target, tab } : current);
    }, () => {
      setLyricsEditor((current) => current === editor ? null : current);
      showToast("저장된 가사를 불러올 수 없습니다.", { tone: "error" });
    });
  }, [song]);
  const openLyricsDialog = useCallback(() => editLyrics("search"), [editLyrics]);
  const openOffsetDialog = useCallback(() => setOffsetOpen(true), []);
  const openDeleteDialog = useCallback(() => setDeleteOpen(true), []);
  const openTranslationDialog = useCallback(() => setTranslationOpen(true), []);
  const closeLyricsDialog = useCallback(() => setLyricsEditor(null), []);
  const closeOffsetDialog = useCallback(() => setOffsetOpen(false), []);
  const closeDeleteDialog = useCallback(() => setDeleteOpen(false), []);
  const closeTranslationDialog = useCallback(() => setTranslationOpen(false), []);
  const handleDrawerTabChange = useCallback((nextTab: DrawerTab, direction: "forward" | "back") => {
    setDrawerEnter(direction);
    setDrawerTab(nextTab);
    if (nextTab === "related") setSeenRelated(true);
  }, []);
  const track = useSongTrack(song);

  // 상단 4요소 GPU FLIP: 앨범아트·제목/아티스트·진행 막대·재생 버튼이 한 몸처럼 함께 이동·모핑한다.
  // 좁은 창에서 1줄 가사를 여닫을 때는 현재 가사 줄도 같은 타이밍으로 이어서 펼치거나 되돌린다.
  // 하단 음량·재생목록 줄(.extras)은 그리드 변형 및 FLIP 합성층에서 완전히 분리해 WebView2에서도 절대 가려지거나 사라지지 않게 둔다.
  const sideRef = useRef<HTMLElement>(null);
  const artRef = useRef<HTMLDivElement>(null);
  const metaRef = useRef<HTMLDivElement>(null);
  const progressRef = useRef<HTMLDivElement>(null);
  const buttonsRef = useRef<HTMLDivElement>(null);
  const teaserRef = useRef<HTMLButtonElement>(null);
  const lyricsDrawerRef = useRef<HTMLElement>(null);
  const lyricsInnerRef = useRef<HTMLDivElement>(null);
  const flipRefs = useMemo<TransportFlipRefs>(
    () => ({ meta: metaRef, progress: progressRef, buttons: buttonsRef }),
    [],
  );
  const prevRectsRef = useRef<FlipSnapshot | null>(null);
  const animsRef = useRef<Animation[]>([]);

  const captureFlip = useCallback(() => {
    const artNode = artRef.current;
    const artRect = artNode?.getBoundingClientRect() ?? null;
    const rawArtRadius = artNode ? parseFloat(getComputedStyle(artNode).borderTopLeftRadius) || 0 : 0;
    // 진행 중인 FLIP을 중단하고 재실행할 때 getComputedStyle의 borderRadius는 scale 보정된 로컬 좌표 값이므로,
    // 현재 화면 표시 배율(artRect.width / offsetWidth)을 곱해 실제 화면 반지름으로 정규화해 이중 보정을 막는다.
    const artScaleX = artNode && artRect && artNode.offsetWidth > 0 ? artRect.width / artNode.offsetWidth : 1;
    const visualArtRadius =
      artRect && artRect.width > 0 ? Math.min(artRect.width / 2, Math.max(0, rawArtRadius * artScaleX)) : rawArtRadius;
    const teaserNode = teaserRef.current;
    const lyricsDrawerNode = lyricsDrawerRef.current;
    const activeLyricTextNode = findAnchorLyricTextEl(lyricsDrawerNode);
    const activeLyricTextRect = activeLyricTextNode?.getBoundingClientRect() ?? null;
    const drawerRect = lyricsDrawerNode?.getBoundingClientRect() ?? null;
    const visibleActiveLyricText =
      activeLyricTextRect &&
      drawerRect &&
      activeLyricTextRect.bottom > drawerRect.top &&
      activeLyricTextRect.top < drawerRect.bottom
        ? activeLyricTextRect
        : null;
    prevRectsRef.current = {
      art: artRect,
      artRadius: visualArtRadius,
      meta: metaRef.current?.getBoundingClientRect() ?? null,
      progress: progressRef.current?.getBoundingClientRect() ?? null,
      buttons: buttonsRef.current?.getBoundingClientRect() ?? null,
      teaser: teaserNode?.getBoundingClientRect() ?? null,
      teaserText: teaserNode?.firstElementChild?.getBoundingClientRect() ?? null,
      activeLyricText: visibleActiveLyricText,
    };
  }, []);

  const startCloseLyrics = useCallback(() => {
    setLyricsFadeIn(false);
    captureFlip();
    const sideRect = sideRef.current?.getBoundingClientRect();
    const drawerRect = lyricsDrawerRef.current?.getBoundingClientRect();
    const reduceMotion = prefersReducedMotion();
    if (!reduceMotion && sideRect && drawerRect && drawerRect.width > 0 && drawerRect.height > 0) {
      setLyricsClosingBox({
        top: drawerRect.top - sideRect.top,
        left: drawerRect.left - sideRect.left,
        width: drawerRect.width,
        height: drawerRect.height,
      });
    } else {
      setLyricsClosingBox(null);
    }
    setLyricsOpen(false);
  }, [captureFlip]);

  const toggleDrawer = useCallback(() => {
    if (!active) {
      onToggleQueue();
      return;
    }
    if (narrow && lyricsOpen) {
      // 가사 → 재생목록 전환: 상단 컴팩트 바가 유지되므로 FLIP 없이 내용만 교체한다.
      setLyricsClosingBox(null);
      setLyricsFadeIn(false);
      setLyricsOpen(false);
      onToggleDrawer();
      return;
    }
    setLyricsClosingBox(null);
    captureFlip();
    onToggleDrawer();
  }, [active, narrow, lyricsOpen, captureFlip, onToggleDrawer, onToggleQueue]);

  const toggleLyrics = useCallback(() => {
    if (!active || !narrow) return;
    if (drawerOpen) {
      // 재생목록 → 가사 전환: 상단 컴팩트 바가 유지되므로 FLIP 없이 부드러운 페이드로 교체한다.
      setLyricsClosingBox(null);
      setLyricsFadeIn(true);
      onToggleDrawer();
      setLyricsOpen(true);
      return;
    }
    if (lyricsOpen) {
      startCloseLyrics();
      return;
    }
    setLyricsClosingBox(null);
    setLyricsFadeIn(false);
    captureFlip();
    setLyricsOpen(true);
  }, [active, narrow, drawerOpen, lyricsOpen, captureFlip, onToggleDrawer, startCloseLyrics]);

  const closeCompact = useCallback(() => {
    if (drawerOpen) {
      captureFlip();
      onToggleDrawer();
    } else if (narrow && lyricsOpen) {
      startCloseLyrics();
    }
  }, [drawerOpen, narrow, lyricsOpen, captureFlip, onToggleDrawer, startCloseLyrics]);

  useLayoutEffect(() => {
    const snap = prevRectsRef.current;
    prevRectsRef.current = null;
    for (const anim of animsRef.current) anim.cancel();
    animsRef.current = [];
    if (!snap || !active) return;
    if (prefersReducedMotion()) return;

    const run = (
      node: HTMLElement | null,
      first: DOMRect | null,
      mode: "box" | "translate" | "centerScale",
      firstRadius?: number,
    ) => {
      if (!node || !first) return;
      const last = node.getBoundingClientRect();
      if (last.width <= 0 || last.height <= 0) return;

      let fromFrame: Keyframe;
      let toFrame: Keyframe = { transform: "none" };
      if (mode === "box") {
        const dx = first.left - last.left;
        const dy = first.top - last.top;
        const sx = first.width / last.width;
        const sy = first.height / last.height;
        if (Math.abs(dx) < 1 && Math.abs(dy) < 1 && Math.abs(sx - 1) < 0.01) return;
        const lastRadius = parseFloat(getComputedStyle(node).borderTopLeftRadius) || 0;
        const compensatedRadius = firstRadius !== undefined && sx > 0 ? firstRadius / sx : lastRadius;
        fromFrame = {
          transform: `translate(${dx}px, ${dy}px) scale(${sx}, ${sy})`,
          borderRadius: `${compensatedRadius}px`,
        };
        toFrame = { transform: "none", borderRadius: `${lastRadius}px` };
      } else if (mode === "centerScale") {
        const dx = first.left + first.width / 2 - (last.left + last.width / 2);
        const dy = first.top + first.height / 2 - (last.top + last.height / 2);
        const s = Math.min(2.2, Math.max(0.42, first.height / last.height));
        if (Math.abs(dx) < 1 && Math.abs(dy) < 1 && Math.abs(s - 1) < 0.01) return;
        fromFrame = { transform: `translate(${dx}px, ${dy}px) scale(${s})` };
      } else {
        const dx = first.left - last.left;
        const dy = first.top - last.top;
        if (Math.abs(dx) < 1 && Math.abs(dy) < 1) return;
        fromFrame = { transform: `translate(${dx}px, ${dy}px)` };
      }

      const anim = node.animate([fromFrame, toFrame], {
        duration: FLIP_DURATION_MS,
        easing: FLIP_EASING,
      });
      anim.onfinish = () => anim.cancel();
      animsRef.current.push(anim);
    };

    run(artRef.current, snap.art, "box", snap.artRadius);
    run(metaRef.current, snap.meta, "translate");
    run(progressRef.current, snap.progress, "translate");
    run(buttonsRef.current, snap.buttons, "centerScale");

    // 좁은 창 1~2줄 가사 → 전체 가사 펼침: 실제 가사 글자 좌표를 맞춘 뒤 위아래로 자연스럽게 펼쳐 낸다.
    if (compact && snap.teaser && lyricsDrawerRef.current && lyricsInnerRef.current) {
      const drawerEl = lyricsDrawerRef.current;
      const innerEl = lyricsInnerRef.current;
      const targetTextEl = findAnchorLyricTextEl(drawerEl);
      const drawerRect = drawerEl.getBoundingClientRect();
      const targetTextRect = targetTextEl?.getBoundingClientRect() ?? null;
      const anchorFromTop = snap.teaserText?.top ?? snap.teaser.top;
      if (drawerRect.height > 0 && targetTextRect && targetTextRect.height > 0) {
        const dy = anchorFromTop - targetTextRect.top;
        const clipTop = Math.max(0, Math.min(drawerRect.height - 1, snap.teaser.top - drawerRect.top));
        const clipBottom = Math.max(0, Math.min(drawerRect.height - clipTop - 1, drawerRect.bottom - snap.teaser.bottom));
        const clipAnim = drawerEl.animate(
          [{ clipPath: `inset(${clipTop}px 0px ${clipBottom}px 0px)` }, { clipPath: "inset(0px 0px 0px 0px)" }],
          { duration: FLIP_DURATION_MS, easing: FLIP_EASING },
        );
        clipAnim.onfinish = () => clipAnim.cancel();
        animsRef.current.push(clipAnim);

        if (Math.abs(dy) >= 1) {
          const slideAnim = innerEl.animate([{ transform: `translateY(${dy}px)` }, { transform: "none" }], {
            duration: FLIP_DURATION_MS,
            easing: FLIP_EASING,
          });
          slideAnim.onfinish = () => slideAnim.cancel();
          animsRef.current.push(slideAnim);
        }
      }
    }

    // 전체 가사 → 1~2줄 가사 접힘: 보고 있던 현재 줄은 아래 미리보기 자리로 내려앉고,
    // 전체 가사 서랍은 펼침의 대칭 역재생(clipPath 수렴 + 페이드 + 수직 추종)으로 닫힌다.
    if (!compact && snap.activeLyricText && teaserRef.current) {
      const teaserTextEl = (teaserRef.current.firstElementChild as HTMLElement | null) ?? teaserRef.current;
      run(teaserTextEl, snap.activeLyricText, "translate");
      const teaserFade = teaserTextEl.animate([{ opacity: 0 }, { opacity: 1 }], {
        duration: 180,
        easing: FLIP_EASING,
        fill: "backwards",
      });
      teaserFade.onfinish = () => teaserFade.cancel();
      animsRef.current.push(teaserFade);
    }

    if (!compact && lyricsDrawerRef.current?.hasAttribute("data-closing")) {
      const drawerEl = lyricsDrawerRef.current;
      const innerEl = lyricsInnerRef.current;
      const teaserEl = teaserRef.current;
      const drawerRect = drawerEl.getBoundingClientRect();
      const teaserRect = teaserEl?.getBoundingClientRect() ?? null;
      const teaserTextRect = teaserEl?.firstElementChild?.getBoundingClientRect() ?? teaserRect;
      if (drawerRect.height > 0 && teaserRect && teaserRect.height > 0) {
        const clipTop = Math.max(0, Math.min(drawerRect.height - 1, teaserRect.top - drawerRect.top));
        const clipBottom = Math.max(0, Math.min(drawerRect.height - clipTop - 1, drawerRect.bottom - teaserRect.bottom));
        const closeDuration = Math.round(FLIP_DURATION_MS * 0.72);
        const clipAnim = drawerEl.animate(
          [
            { clipPath: "inset(0px 0px 0px 0px)", opacity: 1 },
            { clipPath: `inset(${clipTop}px 0px ${clipBottom}px 0px)`, opacity: 0 },
          ],
          { duration: closeDuration, easing: FLIP_EASING, fill: "forwards" },
        );
        clipAnim.onfinish = () => {
          clipAnim.cancel();
          setLyricsClosingBox(null);
        };
        animsRef.current.push(clipAnim);

        if (innerEl && snap.activeLyricText && teaserTextRect) {
          const dy = teaserTextRect.top - snap.activeLyricText.top;
          if (Math.abs(dy) >= 1) {
            const slideAnim = innerEl.animate([{ transform: "none" }, { transform: `translateY(${dy}px)` }], {
              duration: closeDuration,
              easing: FLIP_EASING,
              fill: "forwards",
            });
            slideAnim.onfinish = () => slideAnim.cancel();
            animsRef.current.push(slideAnim);
          }
        }
      } else {
        setLyricsClosingBox(null);
      }
    }

    // 서랍·가사 모드를 닫아 전체 플레이어로 돌아올 때, 보조 요소(좋아요·메뉴·시간·번역·반복)는 이동 중반에 자연스럽게 떠오른다.
    if (!compact) {
      const containers = [metaRef.current, progressRef.current, buttonsRef.current];
      for (const container of containers) {
        if (!container) continue;
        for (const el of container.querySelectorAll<HTMLElement>("[data-full-only]")) {
          const targetOpacity = getComputedStyle(el).opacity || "1";
          const fade = el.animate([{ opacity: 0 }, { opacity: targetOpacity }], {
            duration: 220,
            delay: 140,
            easing: FLIP_EASING,
            fill: "backwards",
          });
          fade.onfinish = () => fade.cancel();
          animsRef.current.push(fade);
        }
      }
    }
  }, [compact, active]);

  useEffect(
    () => () => {
      for (const anim of animsRef.current) anim.cancel();
    },
    [],
  );

  // 서랍 또는 좁은 창 가사 뷰가 열려 있을 때 Esc로 플레이어로 돌아가고, Q로 재생목록을 토글한다.
  useEffect(() => {
    if (!active || !compact) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if (document.querySelector("dialog[open], :popover-open")) return;
      if (event.key === "Escape") {
        event.preventDefault();
        closeCompact();
        return;
      }
      if (
        event.code === "KeyQ" &&
        !event.altKey &&
        !event.ctrlKey &&
        !event.metaKey &&
        !event.shiftKey &&
        !(event.target instanceof Element && event.target.closest("input, textarea, select, [contenteditable]"))
      ) {
        event.preventDefault();
        toggleDrawer();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [active, compact, closeCompact, toggleDrawer]);

  const statusNotice = useMemo(
    () =>
      player.error === "account" ? null : player.error ? (
        <p role="alert" className={styles.error}>
          {playbackMessages[player.error]}
        </p>
      ) : player.ad ? (
        <p role="status" className={styles.notice}>
          광고가 끝나면 곡이 이어집니다.
        </p>
      ) : null,
    [player.error, player.ad],
  );

  const transportActions = useMemo(
    () => (
      <>
        <LikeButton
          track={track}
          shortcut="L"
          className={`${button.icon} ${button.filled} ${button.muted} ${topbar.menuButton}`}
        />
        <SongMenu
          song={song}
          onEditLyrics={editLyrics}
          onAdjustSync={openOffsetDialog}
          onEditTranslation={openTranslationDialog}
          onDeleteLyrics={openDeleteDialog}
        />
      </>
    ),
    [track, song, editLyrics, openOffsetDialog, openTranslationDialog, openDeleteDialog],
  );

  const musicLyricsCredit = song.musicLyrics?.credit;
  const musicLyricsSynced = Boolean(song.musicLyrics?.synced);
  const musicLyricsNote = useMemo(
    () =>
      musicLyricsCredit !== undefined && song.lyricsVersion !== null ? (
        <MusicLyricsNote
          videoId={song.videoId}
          lyricsVersion={song.lyricsVersion}
          credit={musicLyricsCredit}
          synced={musicLyricsSynced}
          onTranslate={openTranslationDialog}
        />
      ) : undefined,
    [song.videoId, song.lyricsVersion, musicLyricsCredit, musicLyricsSynced, openTranslationDialog],
  );

  const activeLines = song.lines.length > 0 ? song.lines : (song.musicLyrics?.lines ?? EMPTY_LINES);
  const activeSynced = song.lines.length > 0 ? song.lyricsSynced : Boolean(song.musicLyrics?.synced);
  const showQuickTranslate = useMemo(
    () => !hasTranslation && !translationOpen && shouldOfferKoreanTranslation(activeLines),
    [hasTranslation, translationOpen, activeLines],
  );
  const quickTranslateButton = showQuickTranslate ? (
    <QuickTranslateButton
      key={`quick-translate:${song.videoId}:${song.lyricsVersion}`}
      song={song}
      lines={activeLines}
      synced={activeSynced}
      onBeforeReload={handleBeforeQuickTranslateReload}
      className={styles.quickTranslate}
    />
  ) : null;

  const lyricStyle = activeLines.length > 0 ? { "--text-lyric": `${lyricSize / 16}rem` } as CSSProperties : undefined;
  const lyricsContent =
    song.lines.length > 0 ? (
      song.lyricsSynced ? (
        <LyricsView
          ref={lyricsHandleRef}
          key={`lyrics:${song.videoId}`}
          lines={song.lines}
          clock={clock}
          showTranslation={showTranslation && hasTranslation}
          onSeek={player.seek}
          active={active && !lyricsClosing}
          playing={player.advancing}
        />
      ) : (
        // 곡이 바뀌면 맨 위부터 다시 보인다.
        <PlainLyricsView
          ref={lyricsHandleRef}
          key={`lyrics:${song.videoId}`}
          lines={song.lines}
          showTranslation={showTranslation && hasTranslation}
        />
      )
    ) : song.musicLyrics ? (
      song.musicLyrics.synced ? (
        <LyricsView
          ref={lyricsHandleRef}
          key={`lyrics:${song.videoId}`}
          lines={song.musicLyrics.lines}
          clock={clock}
          showTranslation={false}
          onSeek={player.seek}
          active={active && !lyricsClosing}
          playing={player.advancing}
          note={musicLyricsNote}
        />
      ) : (
        // 저장된 가사가 없으면 YouTube Music이 주는 가사를 보인다. 저장하면 같은 자리에서 저장된 가사로 바뀐다(보던 곳이 그대로다).
        <PlainLyricsView
          ref={lyricsHandleRef}
          key={`lyrics:${song.videoId}`}
          lines={song.musicLyrics.lines}
          showTranslation={false}
          note={musicLyricsNote}
        />
      )
    ) : (
      <div className={styles.empty}>
        <p className={styles.emptyTitle}>등록된 가사가 없습니다</p>
        <button type="button" className={`${button.pill} ${button.quiet} ${styles.addLyrics}`} onClick={openLyricsDialog}>
          가사 추가
        </button>
      </div>
    );

  return (
    <div className={styles.root} style={lyricStyle}>
      <Backdrop colors={colors} animated={active && player.advancing} />
      {/* 위쪽 막대(검색·설정)는 레이아웃에 따로 있어 패널 위에 그대로 남는다. 접기 버튼은 아래 가운데, 접으면 미니 플레이어가 놓일 자리다. */}
      <button type="button" className={styles.collapse} aria-label="재생 화면 접기" data-tooltip="" onClick={onCollapse}>
        <ChevronDownIcon />
      </button>
      <main className={styles.layout}>
        <section ref={sideRef} className={styles.side} data-compact={compact || undefined} aria-label="플레이어">
          <div className={styles.top}>
            <div className={styles.artSlot}>
              <div ref={artRef} className={styles.art}>
                <PlayerCover
                  videoId={song.videoId}
                  artTrack={song.artTrack}
                  ariaLabel={compact ? "플레이어로 돌아가기" : player.error ? recoveryLabel(player.error) : "재생 또는 일시정지"}
                  tooltip={compact ? "플레이어로 돌아가기" : undefined}
                  onToggle={compact ? closeCompact : player.togglePlay}
                />
                {!compact && player.flash ? (
                  <span
                    key={player.flash.id}
                    className={styles.flash}
                    aria-hidden="true"
                    onAnimationEnd={player.clearFlash}
                  >
                    {player.flash.action === "play" ? <PlayIcon /> : <PauseIcon />}
                  </span>
                ) : null}
              </div>
            </div>

            <Transport
              song={song}
              player={player}
              clock={clock}
              active={active}
              compact={compact}
              flipRefs={flipRefs}
              notice={statusNotice}
              onToggleQueue={toggleDrawer}
              showTranslation={showTranslation && hasTranslation}
              hasTranslation={hasTranslation}
              onToggleTranslation={toggleTranslation}
              actions={transportActions}
            />
          </div>

          {narrow && !compact ? (
            <NarrowLyricTeaser
              key={`teaser:${song.videoId}`}
              teaserRef={teaserRef}
              lines={activeLines}
              synced={activeSynced}
              showTranslation={showTranslation && hasTranslation}
              clock={clock}
              active={active}
              onOpenLyrics={toggleLyrics}
              onAddLyrics={openLyricsDialog}
            />
          ) : null}

          {drawerOpen ? (
            <div className={styles.drawer} data-touch-scroll="" data-no-sheet-drag="">
              <div className={styles.drawerInner}>
                <SegmentedTabs
                  options={DRAWER_TABS}
                  value={drawerTab}
                  onChange={handleDrawerTabChange}
                  label="재생목록 및 관련 항목"
                  idPrefix={tabsId}
                  blur
                  className={styles.drawerTabs}
                />
                <div className={styles.drawerBody}>
                  <div
                    role="tabpanel"
                    id={`${tabsId}-queue-panel`}
                    aria-labelledby={`${tabsId}-queue`}
                    className={styles.drawerPanel}
                    data-enter={drawerEnter}
                    hidden={drawerTab !== "queue"}
                  >
                    <EmbeddedQueue active={active && drawerOpen && drawerTab === "queue"} />
                  </div>
                  <div
                    role="tabpanel"
                    id={`${tabsId}-related-panel`}
                    aria-labelledby={`${tabsId}-related`}
                    className={styles.drawerPanel}
                    data-enter={drawerEnter}
                    hidden={drawerTab !== "related"}
                  >
                    {seenRelated ? <RelatedTab videoId={song.videoId} /> : null}
                  </div>
                </div>
              </div>
            </div>
          ) : narrow && (lyricsOpen || lyricsClosing) ? (
            <section
              ref={lyricsDrawerRef}
              className={styles.lyricsDrawer}
              aria-label={lyricsClosing ? undefined : "가사"}
              aria-hidden={lyricsClosing || undefined}
              inert={lyricsClosing || undefined}
              data-closing={lyricsClosing || undefined}
              data-touch-scroll=""
              data-no-sheet-drag=""
              style={
                lyricsClosingBox
                  ? {
                      top: lyricsClosingBox.top,
                      left: lyricsClosingBox.left,
                      width: lyricsClosingBox.width,
                      height: lyricsClosingBox.height,
                    }
                  : undefined
              }
            >
              <div ref={lyricsInnerRef} className={styles.lyricsDrawerInner} data-fade-in={lyricsFadeIn || undefined}>
                {lyricsContent}
                {!lyricsClosing ? quickTranslateButton : null}
              </div>
            </section>
          ) : null}

          <div className={styles.extras} data-no-sheet-drag="">
            <AirPlayButton className={styles.airplay} />
            <VolumeControl player={player} className={styles.volume} />
            {narrow ? (
              <button
                type="button"
                className={`${button.icon} ${button.muted} ${styles.lyricsToggle}`}
                aria-label={lyricsOpen ? "가사 닫기" : "가사"}
                aria-pressed={lyricsOpen}
                data-tooltip=""
                onClick={toggleLyrics}
              >
                <LyricsIcon />
              </button>
            ) : null}
            <button
              type="button"
              className={`${button.icon} ${button.muted} ${styles.queue}`}
              aria-label={drawerOpen ? "현재 재생목록 닫기" : "현재 재생목록"}
              aria-pressed={drawerOpen}
              data-tooltip=""
              data-shortcut="Q"
              data-queue-button=""
              onClick={toggleDrawer}
            >
              <QueueIcon />
            </button>
          </div>
        </section>

        {/* 넓은 창(> 860px): 오른쪽 칸에 가사를 상시 배치한다. */}
        {!narrow ? (
          <section className={styles.lyrics} aria-label="가사" data-touch-scroll="">
            {lyricsContent}
            {quickTranslateButton}
          </section>
        ) : null}
      </main>
      {lyricsMounted ? (
        <Suspense fallback={null}>
          <LyricsDialog
            song={lyricsEditor?.song.videoId === song.videoId ? lyricsEditor.song : song}
            // 자동 생성 음원은 YouTube Music이 알려 준 길이, 그 밖에는 플레이어가 알려 준 길이를 쓴다.
            durationSec={song.info?.durationSec || Math.round(player.durationMs / 1000)}
            player={player}
            clock={clock}
            open={lyricsTab !== null}
            initialTab={lyricsTab ?? "search"}
            onClose={closeLyricsDialog}
          />
        </Suspense>
      ) : null}
      {offsetMounted ? (
        <Suspense fallback={null}>
          <LyricsOffsetDialog song={song} player={player} clock={clock} open={offsetOpen} onClose={closeOffsetDialog} />
        </Suspense>
      ) : null}
      {deleteMounted ? (
        <Suspense fallback={null}>
          <LyricsDeleteDialog song={song} open={deleteOpen} onClose={closeDeleteDialog} />
        </Suspense>
      ) : null}
      {translationMounted ? (
        <Suspense fallback={null}>
          <TranslationDialog song={song} open={translationOpen} onClose={closeTranslationDialog} />
        </Suspense>
      ) : null}
    </div>
  );
}, areSongPlayerPropsEqual);
