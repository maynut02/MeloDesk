import { Link } from "@/router";
import { memo, useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState, type CSSProperties, type Ref } from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import { IconSwap } from "@/components/IconSwap";
import { CheckIcon, PlaylistIcon, QueueIcon, RefreshIcon, ShuffleIcon, TrashIcon } from "@/components/icons";
import pillLink from "@/components/PillLink.module.css";
import scrollFade from "@/components/ScrollFade.module.css";
import side from "@/components/side/SidePanel.module.css";
import { PANEL_PAD_REM, type MenuOrigin } from "@/components/topbar/floatingPlace";
import { useMorphDuration } from "@/components/topbar/morphDuration";
import topbar from "@/components/topbar/TopBar.module.css";
import { useFloating } from "@/components/topbar/useFloating";
import { useMenu } from "@/components/topbar/useMenu";
import { NewPlaylistForm } from "@/components/tracks/NewPlaylistForm";
import { TrackList } from "@/components/tracks/TrackList";
import { TrackMenu, type TrackMenuHandle } from "@/components/tracks/TrackMenu";
import { createPlaylist } from "@/lib/library";
import { prefersReducedMotion } from "@/lib/motion";
import { MAX_NEW_PLAYLIST_TRACKS, PLAYLIST_LIMIT_MESSAGE, type EditablePlaylist } from "@/lib/music";
import { withMoved, withShuffledRest } from "@/lib/queue";
import { musicHref } from "@/lib/routes";
import { useSidePanel } from "@/lib/settings";
import { useDockMark, useDockable } from "@/lib/sidePanels";
import { tracksSummary, type Track } from "@/lib/song";
import { showToast } from "@/lib/toast";
import { useNowPlaying, useQueue } from "./nowPlayingContext";
import styles from "./QueuePanel.module.css";

export type QueuePanelHandle = {
  /**
   * 패널을 연다. 열려 있으면 닫는다.
   * @param origin 현재 재생목록 버튼이면 그 버튼이 커져 패널이 된다. 버튼이 감춰져 있어 단축키로만 열 때는
   *   패널을 위에 띄울 요소(미니 플레이어)를 준다.
   */
  toggle: (origin: HTMLElement) => void;
};

type Props = {
  ref: Ref<QueuePanelHandle>;
  /**
   * 패널이 붙어 있던 버튼이 사라지는 때를 알리는 값: 재생 화면을 펼치거나 접을 때, 창이 넓어져 창 옆의 패널(QueueDock)로 바뀔 때.
   * 값이 바뀌면 닫는다.
   */
  resetKey: string;
};

/** 패널의 폭(rem). 안쪽 여백은 펼침 패널이 함께 쓰는 값(PANEL_PAD_REM)이다. */
const WIDTH_REM = 24;
/** 화면 가장자리에서 떨어뜨릴 간격(px) */
const EDGE_PX = 8;
/** 버튼 없이 띄울 때 그 요소와 패널 사이 간격(px) */
const GAP_PX = 8;

/**
 * 패널을 놓을 자리(화면 좌표). TopBar.module.css의 .floating이 이 값으로 그린다.
 * - 버튼에서 열면 버튼 자리(left, top, size)에 겹쳐 놓아, 버튼이 그대로 위로 커져 패널이 된다. 버튼은 화면 아래쪽에 있다.
 *   icon은 버튼의 아이콘 크기, dx는 패널 왼쪽이 화면을 벗어날 때 오른쪽으로 민 거리다.
 *   버튼은 누르는 동안 살짝 줄어들고(:active) 누른 직후에는 아직 돌아오는 중이다. 그때 보이는 크기를 재면 줄어든 채로 굳으므로,
 *   줄어들기 전 크기(offsetWidth)를 보이는 자리의 가운데에 맞춰 쓴다.
 * - 아니면 그 요소의 오른쪽 위에서 위로 펼친다(left는 패널의 왼쪽 끝, top은 패널의 아랫변, ox는 펼쳐지기 시작하는 점).
 * room은 화면 위 끝까지 남은 높이다. 목록이 이 안에서 스크롤한다.
 */
type Place =
  | { side: null; left: number; top: number; size: number; icon: number; dx: number; room: number }
  | { side: "above"; left: number; top: number; ox: number; room: number };

function placeFor(origin: HTMLElement): Place {
  const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
  const width = Math.min(WIDTH_REM * rem, innerWidth - 2 * rem);
  const rect = origin.getBoundingClientRect();
  if (origin instanceof HTMLButtonElement) {
    const pad = PANEL_PAD_REM * rem;
    const size = origin.offsetWidth;
    const left = rect.left + (rect.width - size) / 2;
    const top = rect.top + (rect.height - size) / 2;
    return {
      side: null,
      left,
      top,
      size,
      icon: parseFloat(getComputedStyle(origin).fontSize),
      dx: Math.max(0, EDGE_PX - (left + size + pad - width)),
      room: top + size + pad - EDGE_PX,
    };
  }
  const left = Math.max(EDGE_PX, rect.right - width);
  const top = rect.top - GAP_PX;
  return { side: "above", left, top, ox: width - 2 * rem, room: top - EDGE_PX };
}

/**
 * 현재 재생목록 패널. 재생 화면과 미니 플레이어의 현재 재생목록 버튼(단축키 Q)이 함께 여는 하나의 패널이다.
 * 화면을 가리는 창이 아니라 설정 메뉴처럼 버튼에서 펼쳐진다(버튼이 아래쪽에 있어 위로). 바깥을 누르거나 Esc로 닫는다.
 *
 * 곡은 재생 순서대로 한 목록이다: 지나간 곡이 위, 지금 곡이 가운데, 다음 곡이 아래. 지금 곡의 줄은 밝혀 둔다.
 * 열려 있는 동안 곡이 바뀌면 그 표시가 새 곡의 줄로 옮겨 가고, 목록이 새 곡의 자리로 따라 스크롤한다.
 * 곡을 누르면 그 곡으로 건너뛰고, 줄을 끌어 순서를 바꾸고, 곡 메뉴("…", 오른쪽 클릭)로 빼거나 다른 곳에 담는다.
 * 목록 아래에는 구분선 너머로 자동 재생으로 이어질 곡이 따로 놓인다(NowPlaying). 누르면 그 곡까지가 목록으로 옮겨 와 재생된다.
 * 맨 아랫줄의 아이콘 버튼으로 다음 곡을 섞고, 목록을 플레이리스트로 저장하고, 지금 곡만 남기고 비운다(자동 재생 곡은 거기에 들지 않는다).
 */
/** 닫힘·슬라이드 전환이 끝난 뒤 숨은 QueueBody(200+ 곡 DOM·useQueue 구독)를 정리한다. 열릴 때는 같은 렌더에서 즉시 마운트한다. */
function useRetainedOpen(open: boolean, closeDelayMs: number): boolean {
  const [mounted, setMounted] = useState(open);
  if (open && !mounted) setMounted(true);
  useEffect(() => {
    if (open || !mounted) return;
    const timer = window.setTimeout(() => setMounted(false), closeDelayMs);
    return () => window.clearTimeout(timer);
  }, [open, mounted, closeDelayMs]);
  return mounted;
}

const POPUP_UNMOUNT_MS = 350;
const DOCK_UNMOUNT_MS = 480;

export const QueuePanel = memo(function QueuePanel({ ref, resetKey }: Props) {
  // 열리면 지금 곡의 줄에 초점을 둔다.
  const menu = useMenu('[aria-current="true"] [data-row-main]');
  const { open, setOpen, rootRef, buttonRef, menuId } = menu;
  const floating = useFloating(menu);
  const panelRef = useRef<HTMLDivElement>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef, floatingRef: rootRef, session: floating.session });
  /** 마지막으로 연 자리. 닫히는 동안에도 패널이 그 자리에서 줄어들도록 닫은 뒤에도 둔다. */
  const [place, setPlace] = useState<Place | null>(null);
  const trackMenuRef = useRef<TrackMenuHandle>(null);

  const [shownKey, setShownKey] = useState(resetKey);
  if (resetKey !== shownKey) {
    setShownKey(resetKey);
    setOpen(false);
  }
  const bodyMounted = useRetainedOpen(open, POPUP_UNMOUNT_MS);

  useImperativeHandle(ref, () => ({
    toggle: (origin) => {
      if (open) {
        setOpen(false);
        return;
      }
      setPlace(placeFor(origin));
      floating.show(origin, origin instanceof HTMLButtonElement ? origin : null);
    },
  }));

  const close = useCallback(() => setOpen(false), [setOpen]);
  const openTrackMenu = useCallback((track: Track, origin: MenuOrigin) => trackMenuRef.current?.open(track, origin), []);

  if (!place) return <div ref={rootRef} popover="manual" className={`${topbar.menuAnchor} ${topbar.floating}`} />;

  return (
    <div
      ref={rootRef}
      popover="manual"
      className={`${topbar.menuAnchor} ${topbar.floating} ${styles.root}`}
      data-side={place.side ?? undefined}
      data-grow={place.side ? undefined : "up"}
      style={
        {
          left: place.left,
          top: place.top,
          "--menu-width": `${WIDTH_REM}rem`,
          "--room": `${place.room}px`,
          [place.side ? "--ox" : "--trigger"]: `${place.side ? place.ox : place.size}px`,
          "--dx": place.side ? undefined : `${place.dx}px`,
        } as CSSProperties
      }
    >
      {place.side ? null : (
        // 패널이 덮은 현재 재생목록 버튼 자리에 대신 그리는 닫기 버튼. 키보드는 Esc로 닫으므로 Tab 순서에는 넣지 않는다.
        <button
          type="button"
          className={topbar.floatingClose}
          style={{ fontSize: place.icon }}
          aria-label="현재 재생목록 닫기"
          tabIndex={-1}
          hidden={!open}
          onClick={close}
        >
          <QueueIcon />
        </button>
      )}
      {/* 닫힐 때도 사라지는 애니메이션을 보이도록 늘 그려 두고 hidden으로 숨긴다. 다시 열 때마다 새로 그린다(Floating.session). */}
      <div
        key={floating.session}
        ref={panelRef}
        id={menuId}
        role="dialog"
        aria-label="현재 재생목록"
        className={`${topbar.morph} ${topbar.menu}`}
        hidden={!open}
        onKeyDown={(event) => {
          // 여는 단축키로 닫기도 한다. 패널 안의 버튼에 초점이 있으면 재생 화면의 단축키(Transport)는 듣지 않으므로 여기서 받는다.
          if (event.code !== "KeyQ" || event.altKey || event.ctrlKey || event.metaKey) return;
          if (event.target instanceof HTMLInputElement) return;
          event.preventDefault();
          close();
        }}
      >
        {bodyMounted ? <QueueBody active={open} onNavigate={close} onMenu={openTrackMenu} /> : null}
      </div>
      {/*
        곡 줄의 메뉴. 이 요소 안에 둬야 메뉴를 누르는 것이 패널 바깥을 누른 것(useMenu)으로 치이지 않는다.
        패널이 닫히면 함께 없앤다. 열린 채 남으면 패널을 다시 열 때 따라 나온다.
      */}
      {open ? <TrackMenu ref={trackMenuRef} fromQueue onNavigate={close} /> : null}
    </div>
  );
});

/**
 * 창 옆(오른쪽)에 고정한 현재 재생목록. 창이 넓고(lib/sidePanels) 재생목록에 곡이 있으면 있다.
 * 미니 플레이어의 현재 재생목록 버튼과 단축키 Q가 넣었다 뺀다(NowPlayingSheet). 내용과 동작은 버튼에서 펼쳐지는 패널과 같다.
 * 페이지와 함께 재생 화면에 덮이므로 페이지 층(App의 PageLayer)에 둔다.
 */
export function QueueDock() {
  const dockable = useDockable();
  const empty = useQueue().tracks.length === 0;
  return dockable && !empty ? <DockedQueue /> : null;
}

const DockedQueue = memo(function DockedQueue() {
  // 뺀 동안에도 밀려 나가는 전환(--side-slide = 420ms) 동안만 그려 두고, 완료 후 DOM과 구독을 정리한다.
  const shown = useSidePanel("queue");
  useDockMark("queue", shown);
  const bodyMounted = useRetainedOpen(shown, DOCK_UNMOUNT_MS);
  // 다시 넣을 때마다 목록을 새로 그려 지금 곡의 자리에서 시작한다. 뺀 동안에는 줄의 높이를 잴 수 없어 곡을 따라가지 못한다.
  const [session, setSession] = useState(0);
  const [wasShown, setWasShown] = useState(shown);
  if (shown !== wasShown) {
    setWasShown(shown);
    if (shown) setSession((value) => value + 1);
  }
  const trackMenuRef = useRef<TrackMenuHandle>(null);
  const openTrackMenu = useCallback((track: Track, origin: MenuOrigin) => trackMenuRef.current?.open(track, origin), []);
  return (
    <aside
      className={`${side.panel} ${side.queue} ${styles.dock}`}
      aria-label="현재 재생목록"
      data-queue-dock=""
      hidden={!shown}
      inert={!shown}
    >
      {bodyMounted ? <QueueBody key={session} active={shown} onMenu={openTrackMenu} /> : null}
      {/* 곡 줄의 메뉴. 이 요소 안에 둬야 메뉴가 떠 있는 동안 목록이 지금 곡을 따라 스크롤하지 않는다(QueueBody). */}
      {shown ? <TrackMenu ref={trackMenuRef} fromQueue /> : null}
    </aside>
  );
});

/**
 * 재생 화면 왼쪽 서랍(SongPlayer)에 내장되는 현재 재생목록.
 * 탭 헤더에 "현재 재생목록" 이름이 이미 있으므로 내부 제목은 생략하고 요약 줄·스크롤 목록·하단 작업 막대만 채운다.
 */
export const EmbeddedQueue = memo(function EmbeddedQueue({ active }: { active: boolean }) {
  const [session, setSession] = useState(0);
  const [wasActive, setWasActive] = useState(active);
  if (active !== wasActive) {
    setWasActive(active);
    if (active) setSession((value) => value + 1);
  }
  const trackMenuRef = useRef<TrackMenuHandle>(null);
  const openTrackMenu = useCallback((track: Track, origin: MenuOrigin) => trackMenuRef.current?.open(track, origin), []);
  return (
    <div className={styles.embeddedHost} data-player-drawer="">
      <QueueBody key={session} active={active} embedded showTitle={false} onMenu={openTrackMenu} />
      <TrackMenu ref={trackMenuRef} fromQueue />
    </div>
  );
});

type BodyProps = {
  /** 화면에 보이고 있는지. 닫혀 있는 동안은 숨은 목록 스크롤·레이아웃 측정을 건너뛴다. */
  active?: boolean;
  /** 저장한 플레이리스트의 화면으로 갈 때 부른다(버튼에서 펼친 패널을 닫는다). */
  onNavigate?: () => void;
  onMenu: (track: Track, origin: MenuOrigin) => void;
  /** 내장 레이아웃(재생 화면 서랍)이면 남은 높이를 다 채워 스크롤한다. */
  embedded?: boolean;
  /** 헤더에 "현재 재생목록" 제목을 보일지. 탭 안에 놓일 때는 중복을 피하기 위해 끈다. */
  showTitle?: boolean;
};

const QueueBody = memo(function QueueBody({ active = true, onNavigate, onMenu, embedded = false, showTitle = true }: BodyProps) {
  const { tracks, index, upcoming, queueLoad } = useQueue();
  const { jumpTo, editQueue, clearQueue, retryQueue } = useNowPlaying();
  const tooMany = tracks.length > MAX_NEW_PLAYLIST_TRACKS;
  /** 맨 아랫줄의 상태: 버튼 묶음이거나, 저장할 이름을 받는 양식 */
  const [naming, setNaming] = useState(false);
  /** 플레이리스트로 저장한 목록과 그 플레이리스트. 목록이 바뀌면 지난 일이다. */
  const [stored, setStored] = useState<{ tracks: readonly Track[]; playlist: EditablePlaylist } | null>(null);
  const saved = stored?.tracks === tracks ? stored.playlist : null;
  /** 이름 양식을 막 거뒀다. 사라진 입력칸 대신 저장 버튼(저장했으면 저장한 플레이리스트 링크)으로 초점을 돌려준다. */
  const refocus = useRef(false);
  const focusBack = useCallback((node: HTMLElement | null) => {
    if (!node || !refocus.current) return;
    refocus.current = false;
    node.focus();
  }, []);
  const scrollRef = useRef<HTMLDivElement>(null);
  const summary = useMemo(() => tracksSummary(tracks), [tracks]);
  const handlePlayTrack = useCallback(
    (at: number) => {
      const track = tracks[at];
      if (track) jumpTo(track.videoId, at);
    },
    [tracks, jumpTo],
  );
  const handleMoveTrack = useCallback(
    (from: number, to: number) => editQueue((queue) => withMoved(queue, from, to)),
    [editQueue],
  );
  const handlePlayUpcoming = useCallback(
    (at: number) => {
      const track = upcoming[at];
      if (track) jumpTo(track.videoId);
    },
    [upcoming, jumpTo],
  );

  // active: false -> true로 다시 열릴 때 스크롤이 현재 곡 밖으로 벗어나 있어도 가상화 창이 즉시 현재 곡으로 재정렬되게 한다.
  const [recenterKey, setRecenterKey] = useState(0);
  const [wasActive, setWasActive] = useState(active);
  if (active !== wasActive) {
    setWasActive(active);
    if (active) setRecenterKey((value) => value + 1);
  }

  // 열릴 때 지금 곡부터 보인다. 바로 앞 곡 하나를 위에 걸쳐 둬, 지나간 곡이 위에 있음을 알린다.
  // 열려 있는 동안 곡이 바뀌면 새 곡이 그 자리에 오도록 부드럽게 따라간다. 줄의 모양이 옮겨 가는 것(CSS)과 함께 보인다.
  // 패널이 화면에 놓인 뒤라야 잴 수 있어(useFloating이 layout effect에서 띄운다) 그 뒤에 도는 effect에서 한다.
  const currentId = tracks[index]?.videoId;
  const placedRef = useRef(false);
  useEffect(() => {
    if (!active) return;
    const scroller = scrollRef.current;
    // 재생 상태가 도착하기 전에도 선택한 줄은 이미 정해져 있다. 같은 영상도 위치로 구분한다.
    const current = scroller?.querySelector("ol")?.querySelector(`li[data-index="${index}"]`);
    if (!scroller || !current) return;
    const follow = placedRef.current;
    placedRef.current = true;
    // 줄을 끌어 옮기는 중이거나 곡 줄의 메뉴가 떠 있으면(목록이 스크롤하면 닫힌다) 그대로 둔다.
    const busy =
      scroller.querySelector("[data-dragging]") ??
      scroller.closest("[popover], [data-queue-dock], [data-player-drawer]")?.querySelector(":popover-open");
    if (follow && busy) return;
    // 위에 걸쳐 둘 줄(바로 앞 곡)보다 앞선 줄들의 높이만큼 내린다.
    // prev가 실제 곡 줄(li[data-index])이 아니라 가상화 상단 스페이서이면 current.top - first.top - current.height로 계산한다.
    const prev = current.previousElementSibling;
    const first = current.parentElement?.firstElementChild;
    let top = 0;
    if (first) {
      const firstTop = first.getBoundingClientRect().top;
      if (prev?.matches("li[data-index]")) {
        top = Math.max(0, prev.getBoundingClientRect().top - firstTop);
      } else {
        const curRect = current.getBoundingClientRect();
        top = Math.max(0, curRect.top - firstTop - curRect.height);
      }
    }
    const smooth = follow && Math.abs(scroller.scrollTop - top) < scroller.clientHeight && !prefersReducedMotion();
    scroller.scrollTo({ top, behavior: smooth ? "smooth" : "instant" });
  }, [active, currentId, index, recenterKey]);

  const actionButtons = (
    <div className={embedded ? styles.embeddedActions : `${group.group} ${styles.actions}`}>
      <button
        type="button"
        className={embedded ? `${button.icon} ${button.muted} ${styles.embeddedAction}` : button.pill}
        aria-label="셔플"
        data-tooltip=""
        // 다음 곡이 둘 이상 있어야 섞을 것이 있다.
        aria-disabled={tracks.length - 1 - index < 2 || undefined}
        onClick={() => {
          if (tracks.length - 1 - index >= 2) editQueue(withShuffledRest);
        }}
      >
        <ShuffleIcon />
      </button>
      {/* 저장한 목록은 바뀔 때까지 꺼 둔다. 같은 목록을 거듭 저장하지 않게 한다. */}
      <button
        ref={saved ? undefined : focusBack}
        type="button"
        className={embedded ? `${button.icon} ${button.muted} ${styles.embeddedAction}` : button.pill}
        aria-label={queueLoad ? "플레이리스트로 저장: 모든 곡을 불러온 뒤 저장할 수 있습니다" : saved ? "플레이리스트로 저장됨" : tooMany ? `플레이리스트로 저장: 최대 ${MAX_NEW_PLAYLIST_TRACKS}곡` : "플레이리스트로 저장"}
        data-tooltip=""
        aria-disabled={!!queueLoad || saved !== null || tooMany || undefined}
        onClick={() => {
          if (queueLoad) return;
          if (tooMany) return showToast(PLAYLIST_LIMIT_MESSAGE);
          if (saved === null) setNaming(true);
        }}
      >
        <IconSwap active={saved !== null} on={<CheckIcon />} off={<PlaylistIcon />} />
      </button>
      <button
        type="button"
        className={
          embedded
            ? `${button.icon} ${button.muted} ${styles.embeddedAction} ${styles.embeddedDanger}`
            : `${button.pill} ${button.danger}`
        }
        aria-label="현재 재생목록 비우기"
        data-tooltip=""
        aria-disabled={(!queueLoad && tracks.length < 2) || undefined}
        onClick={() => {
          if (queueLoad || tracks.length >= 2) clearQueue();
        }}
      >
        <TrashIcon />
      </button>
    </div>
  );

  const namingForm = (
    <NewPlaylistForm
      autoFocus
      submitLabel="저장"
      disabled={!!queueLoad || tooMany}
      onCancel={() => {
        refocus.current = true;
        setNaming(false);
      }}
      onCreate={(name) => {
        refocus.current = true;
        setNaming(false);
        // 계정에 만들어진 뒤에 저장했다고 알린다. 만들지 못하면 알림(toast)이 뜬다.
        void createPlaylist(name, tracks).then((playlist) => {
          if (playlist) setStored({ tracks, playlist });
        });
      }}
    />
  );

  return (
    <div className={embedded ? `${styles.body} ${styles.embedded}` : styles.body}>
      <header className={showTitle ? styles.header : `${styles.header} ${styles.compactHeader}`}>
        <div className={styles.heading}>
          {showTitle ? <h2 className={styles.title}>현재 재생목록</h2> : null}
          <p className={styles.summary} role="status">
            {queueLoad ? `${tracks.length.toLocaleString("ko-KR")}곡 · ${queueLoad === "loading" ? "불러오는 중…" : "이어받기 실패"}` : summary}
          </p>
          {!queueLoad && tooMany && <p className={styles.summary} role="status">저장은 최대 {MAX_NEW_PLAYLIST_TRACKS}곡까지 가능</p>}
        </div>
        {queueLoad === "failed" ? (
          <button
            type="button"
            className={`${button.icon} ${button.muted} ${styles.embeddedAction}`}
            aria-label="나머지 곡 다시 시도"
            data-tooltip=""
            onClick={() => retryQueue()}
          >
            <RefreshIcon />
          </button>
        ) : null}
        {saved ? (
          <p className={styles.saved} role="status">
            <Link ref={focusBack} href={musicHref({ kind: "playlist", id: saved.id })} className={pillLink.link} onClick={onNavigate}>
              {saved.title}
            </Link>
            에 저장되었습니다.
          </p>
        ) : null}
        {embedded && !naming ? actionButtons : null}
      </header>
      {embedded && naming ? <div className={styles.embeddedForm}>{namingForm}</div> : null}

      <div ref={scrollRef} className={`${styles.scroll} ${scrollFade.fade}`}>
        <TrackList
          compact
          tracks={tracks}
          label="현재 재생목록"
          recenterKey={recenterKey}
          onPlay={handlePlayTrack}
          onMove={handleMoveTrack}
          onMenu={onMenu}
        />
        {upcoming.length > 0 ? (
          <>
            <hr className={styles.divider} />
            <TrackList
              compact
              tracks={upcoming}
              label="자동 재생"
              onPlay={handlePlayUpcoming}
              onMenu={onMenu}
            />
          </>
        ) : null}
      </div>

      {embedded ? null : <footer className={styles.footer}>{naming ? namingForm : actionButtons}</footer>}
    </div>
  );
});
