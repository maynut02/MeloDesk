import { lazy, memo, Suspense, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import button from "@/components/Button.module.css";
import { ChevronDownIcon, PauseIcon, PlayIcon, QueueIcon, RefreshIcon } from "@/components/icons";
import { Shelf, ShelvesSkeleton } from "@/components/music/Shelf";
import scrollFade from "@/components/ScrollFade.module.css";
import { SegmentedTabs, type TabOption } from "@/components/SegmentedTabs";
import topbar from "@/components/topbar/TopBar.module.css";
import { LikeButton } from "@/components/tracks/LikeButton";
import { api } from "@/lib/api";
import { markLyricsSaved } from "@/lib/lyricsPresence";
import type { BackdropColors } from "@/lib/palette";
import type { Song } from "@/lib/song";
import { showToast } from "@/lib/toast";
import { useLoaded } from "@/lib/useLoaded";
import { AirPlayButton } from "./AirPlayButton";
import { Backdrop } from "./Backdrop";
import type { LyricsTab } from "./LyricsDialog";
import { LyricsView, PlainLyricsView } from "./LyricsView";
import { useNowPlaying } from "./nowPlayingContext";
import { PlayerCover } from "./PlayerCover";
import { EmbeddedQueue } from "./QueuePanel";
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

type DrawerTab = "queue" | "related";

const DRAWER_TABS: readonly TabOption<DrawerTab>[] = [
  { value: "queue", label: "현재 재생목록" },
  { value: "related", label: "관련 항목" },
];

const FLIP_EASING = "cubic-bezier(0.22, 1, 0.36, 1)";
const FLIP_DURATION_MS = 420;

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
};

/**
 * YouTube Music이 주는 가사 끝에 붙는 칸: 가사의 출처와, 그 가사를 이 곡의 가사로 저장하는 버튼.
 * 저장해야 번역을 붙이고 버전 기록에 남는다(Song.musicLyrics).
 */
const MusicLyricsNote = memo(function MusicLyricsNote({
  videoId,
  credit,
  synced,
}: {
  videoId: string;
  credit: string;
  synced: boolean;
}) {
  const { reload } = useNowPlaying();
  const [saving, setSaving] = useState(false);

  const save = async () => {
    if (saving) return;
    setSaving(true);
    try {
      await api.saveLyrics(videoId, { source: "ytmusic" });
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
        {credit ? ` · ${credit}` : ""}
      </p>
      <button
        type="button"
        className={`${button.pill} ${button.quiet} ${styles.addLyrics} ${styles.saveLyrics}`}
        aria-disabled={saving || undefined}
        onClick={() => void save()}
      >
        {saving ? "저장 중…" : "가사 저장"}
      </button>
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

/**
 * 펼친 재생 패널의 내용: 왼쪽에 플레이어(서랍을 열면 앨범아트·제목·탐색 막대·재생 버튼이 함께 상단으로 밀려 올라가고
 * 아래에 현재 재생목록·관련 항목이 카드 구분 없이 배경 위에 바로 펼쳐진다), 오른쪽에는 온전히 가사만 배치한다.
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
  const [drawerTab, setDrawerTab] = useState<DrawerTab>("queue");
  const [drawerEnter, setDrawerEnter] = useState<"forward" | "back">();
  const [seenRelated, setSeenRelated] = useState(false);
  const [showTranslation, setShowTranslation] = useState(true);
  /** 가사 창을 열 때 보일 탭. 닫혀 있으면 null이다. */
  const [lyricsTab, setLyricsTab] = useState<LyricsTab | null>(null);
  const [offsetOpen, setOffsetOpen] = useState(false);
  const [deleteOpen, setDeleteOpen] = useState(false);
  const lyricsMounted = useDialogMounted(lyricsTab !== null);
  const offsetMounted = useDialogMounted(offsetOpen);
  const deleteMounted = useDialogMounted(deleteOpen);

  const [shownVideoId, setShownVideoId] = useState(song.videoId);
  if (shownVideoId !== song.videoId) {
    setShownVideoId(song.videoId);
    setShowTranslation(true);
  }
  const hasTranslation = useMemo(() => song.lines.some((line) => line.translation), [song.lines]);
  const toggleTranslation = useCallback(() => setShowTranslation((value) => !value), []);
  const openLyricsDialog = useCallback(() => setLyricsTab("search"), []);
  const openOffsetDialog = useCallback(() => setOffsetOpen(true), []);
  const openDeleteDialog = useCallback(() => setDeleteOpen(true), []);
  const closeLyricsDialog = useCallback(() => setLyricsTab(null), []);
  const closeOffsetDialog = useCallback(() => setOffsetOpen(false), []);
  const closeDeleteDialog = useCallback(() => setDeleteOpen(false), []);
  const handleDrawerTabChange = useCallback((nextTab: DrawerTab, direction: "forward" | "back") => {
    setDrawerEnter(direction);
    setDrawerTab(nextTab);
    if (nextTab === "related") setSeenRelated(true);
  }, []);
  const track = useSongTrack(song);

  // 상단 4요소 GPU FLIP: 앨범아트·제목/아티스트·진행 막대·재생 버튼이 한 몸처럼 함께 이동·모핑한다.
  // 하단 음량·재생목록 줄(.extras)은 그리드 변형 및 FLIP 합성층에서 완전히 분리해 WebView2에서도 절대 가려지거나 사라지지 않게 둔다.
  const artRef = useRef<HTMLDivElement>(null);
  const metaRef = useRef<HTMLDivElement>(null);
  const progressRef = useRef<HTMLDivElement>(null);
  const buttonsRef = useRef<HTMLDivElement>(null);
  const flipRefs = useMemo<TransportFlipRefs>(
    () => ({ meta: metaRef, progress: progressRef, buttons: buttonsRef }),
    [],
  );
  const prevRectsRef = useRef<FlipSnapshot | null>(null);
  const animsRef = useRef<Animation[]>([]);

  const toggleDrawer = useCallback(() => {
    if (!active) {
      onToggleQueue();
      return;
    }
    const artNode = artRef.current;
    prevRectsRef.current = {
      art: artNode?.getBoundingClientRect() ?? null,
      artRadius: artNode ? parseFloat(getComputedStyle(artNode).borderTopLeftRadius) || 0 : 0,
      meta: metaRef.current?.getBoundingClientRect() ?? null,
      progress: progressRef.current?.getBoundingClientRect() ?? null,
      buttons: buttonsRef.current?.getBoundingClientRect() ?? null,
    };
    onToggleDrawer();
  }, [active, onToggleDrawer, onToggleQueue]);

  useLayoutEffect(() => {
    const snap = prevRectsRef.current;
    prevRectsRef.current = null;
    for (const anim of animsRef.current) anim.cancel();
    animsRef.current = [];
    if (!snap || !active) return;
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;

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

    // 서랍을 닫아 전체 플레이어로 돌아올 때, 보조 요소(좋아요·메뉴·시간·번역·반복)는 이동 중반에 자연스럽게 떠오른다.
    if (!drawerOpen) {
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
  }, [drawerOpen, active]);

  useEffect(
    () => () => {
      for (const anim of animsRef.current) anim.cancel();
    },
    [],
  );

  // 서랍이 열려 있을 때 Esc 또는 Q(서랍 안 버튼·탭에 초점이 있을 때 포함)로 닫는다.
  useEffect(() => {
    if (!active || !drawerOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if (document.querySelector("dialog[open], :popover-open")) return;
      if (event.key === "Escape") {
        event.preventDefault();
        toggleDrawer();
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
  }, [active, drawerOpen, toggleDrawer]);

  const statusNotice = useMemo(
    () =>
      player.error ? (
        <p role="alert" className={styles.error}>
          {player.error}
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
          onEditLyrics={setLyricsTab}
          onAdjustSync={openOffsetDialog}
          onDeleteLyrics={openDeleteDialog}
        />
      </>
    ),
    [track, song, openOffsetDialog, openDeleteDialog],
  );

  const musicLyricsCredit = song.musicLyrics?.credit;
  const musicLyricsSynced = Boolean(song.musicLyrics?.synced);
  const musicLyricsNote = useMemo(
    () =>
      musicLyricsCredit !== undefined ? (
        <MusicLyricsNote videoId={song.videoId} credit={musicLyricsCredit} synced={musicLyricsSynced} />
      ) : undefined,
    [song.videoId, musicLyricsCredit, musicLyricsSynced],
  );

  return (
    <div className={styles.root}>
      <Backdrop colors={colors} animated={active && player.advancing} />
      {/* 위쪽 막대(검색·설정)는 레이아웃에 따로 있어 패널 위에 그대로 남는다. 접기 버튼은 아래 가운데, 접으면 미니 플레이어가 놓일 자리다. */}
      <button type="button" className={styles.collapse} aria-label="재생 화면 접기" data-tooltip="" onClick={onCollapse}>
        <ChevronDownIcon />
      </button>
      <main className={styles.layout}>
        <section className={styles.side} data-drawer-open={drawerOpen || undefined} aria-label="플레이어">
          <div className={styles.top}>
            <div className={styles.artSlot}>
              <div ref={artRef} className={styles.art}>
                <PlayerCover
                  videoId={song.videoId}
                  artTrack={song.artTrack}
                  ariaLabel={drawerOpen ? "플레이어로 돌아가기" : "재생 또는 일시정지"}
                  tooltip={drawerOpen ? "플레이어로 돌아가기" : undefined}
                  onToggle={drawerOpen ? toggleDrawer : player.togglePlay}
                />
                {!drawerOpen && player.flash ? (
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
              compact={drawerOpen}
              flipRefs={flipRefs}
              notice={statusNotice}
              onToggleQueue={toggleDrawer}
              showTranslation={showTranslation && hasTranslation}
              hasTranslation={hasTranslation}
              onToggleTranslation={toggleTranslation}
              actions={transportActions}
            />
          </div>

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
                    <EmbeddedQueue active={active && drawerOpen && drawerTab === "queue"} onNavigate={onCollapse} />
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
          ) : null}

          <div className={styles.extras} data-no-sheet-drag="">
            <AirPlayButton className={styles.airplay} />
            <VolumeControl player={player} className={styles.volume} />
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

        {/* 가사는 터치로 끌어 넘겨 보므로, 터치로는 여기서 재생 패널을 끌어내리지 않는다(마우스는 된다). */}
        <section className={styles.lyrics} aria-label="가사" data-touch-scroll="">
          {song.lines.length > 0 ? (
            song.lyricsSynced ? (
              <LyricsView
                lines={song.lines}
                clock={clock}
                showTranslation={showTranslation && hasTranslation}
                onSeek={player.seek}
                active={active}
              />
            ) : (
              // 곡이 바뀌면 맨 위부터 다시 보인다.
              <PlainLyricsView key={song.videoId} lines={song.lines} showTranslation={showTranslation && hasTranslation} />
            )
          ) : song.musicLyrics ? (
            song.musicLyrics.synced ? (
              <LyricsView
                key={song.videoId}
                lines={song.musicLyrics.lines}
                clock={clock}
                showTranslation={false}
                onSeek={player.seek}
                active={active}
                note={musicLyricsNote}
              />
            ) : (
              // 저장된 가사가 없으면 YouTube Music이 주는 가사를 보인다. 저장하면 같은 자리에서 저장된 가사로 바뀐다(보던 곳이 그대로다).
              <PlainLyricsView
                key={song.videoId}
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
          )}
        </section>
      </main>
      {lyricsMounted ? (
        <Suspense fallback={null}>
          <LyricsDialog
            song={song}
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
    </div>
  );
}, areSongPlayerPropsEqual);
