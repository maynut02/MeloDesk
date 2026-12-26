import { memo, useCallback, useImperativeHandle, useRef, useState, type Ref } from "react";
import {
  CheckIcon,
  ChevronRightIcon,
  DownloadIcon,
  HeartIcon,
  MixIcon,
  MoreHorizontalIcon,
  PlaylistIcon,
  PlusIcon,
  QueueIcon,
  TrashIcon,
} from "@/components/icons";
import { MarqueeText } from "@/components/MarqueeText";
import { exportLyrics } from "@/lib/lyricsExport";
import scrollFade from "@/components/ScrollFade.module.css";
import { useNowPlaying, useQueue } from "@/components/player/nowPlayingContext";
import { menuPlaceProps, placeMenu, type MenuOrigin, type MenuPlace } from "@/components/topbar/floatingPlace";
import { useMorphDuration } from "@/components/topbar/morphDuration";
import { revealOrder } from "@/components/topbar/reveal";
import topbar from "@/components/topbar/TopBar.module.css";
import { useDrilldown } from "@/components/topbar/useDrilldown";
import { useFloating } from "@/components/topbar/useFloating";
import { useMenu } from "@/components/topbar/useMenu";
import { removeFromPlaylist, toggleLike, useLiked } from "@/lib/library";
import { nextTrackIndex, queueIndexOf, withoutTrack } from "@/lib/queue";
import type { Track } from "@/lib/song";
import { PlaylistPicker } from "./PlaylistPicker";
import { TrackAccountItems, TrackGoItems, useTrackMenuInfo } from "./TrackMusicItems";

export type TrackMenuHandle = {
  /** 이 곡의 메뉴를 연다. 이미 그 버튼으로 열려 있으면 닫는다. */
  open: (track: Track, origin: MenuOrigin) => void;
};

type Props = {
  ref: Ref<TrackMenuHandle>;
  /** 이 플레이리스트의 줄에서 여는 메뉴다. "이 플레이리스트에서 삭제"가 생기고, 담을 곳 목록에서는 이 플레이리스트가 빠진다. */
  fromPlaylistId?: string;
  /**
   * 현재 재생목록 패널의 줄에서 여는 메뉴다. 목록의 곡이면 "현재 재생목록에 추가"가 빠지고 "현재 재생목록에서 삭제"가 생긴다
   * (지금 곡은 삭제하지 못한다). 자동 재생 구간의 곡이면 "자동 재생에서 삭제"가 생긴다.
   */
  fromQueue?: boolean;
  withLyrics?: boolean;
  /** 재생 기록의 줄에서 여는 메뉴다. "기록에서 삭제"가 생기고, 누르면 그 곡으로 부른다. */
  onRemoveFromHistory?: (track: Track) => void;
  /** 앨범·아티스트 화면으로 갈 때 부른다. 이 메뉴를 띄운 패널(현재 재생목록, 검색칸 목록)을 닫는 데 쓴다. */
  onNavigate?: () => void;
};

/**
 * 곡 줄의 메뉴(검색 결과, 플레이리스트의 곡, 현재 재생목록, 재생 기록). 줄 끝의 "…" 버튼이나 줄을 오른쪽 클릭해 연다(TrackMenuHandle.open).
 * YouTube Music의 곡 메뉴와 같은 구성이다: 믹스 시작, 다음에 재생, 현재 재생목록에 추가, 좋아요·싫어요, 보관함에 저장,
 * 플레이리스트에 담기(하위 화면), 앨범·아티스트로 이동, 공유, 다시 듣기에 고정. 플레이리스트·현재 재생목록·재생 기록의 줄이면 거기서 삭제도 있다.
 * 앨범·아티스트와 계정의 상태(싫어요, 보관함, 고정)는 열 때 YouTube Music에서 받는다(useTrackMenuInfo).
 * 목록마다 하나만 두고 연 곡에 따라 내용을 바꾼다. 설정 메뉴와 같은 패널을 최상위 층에 띄운다(useFloating).
 * 바깥을 누르거나 Esc, 줄이 스크롤로 옮겨 가거나 창 크기가 바뀌면 닫힌다.
 */
export const TrackMenu = memo(function TrackMenu({
  ref,
  fromPlaylistId,
  fromQueue = false,
  withLyrics,
  onRemoveFromHistory,
  onNavigate,
}: Props) {
  const { startMix } = useNowPlaying();
  const menu = useMenu();
  const { open, setOpen, buttonRef, rootRef, menuId } = menu;
  const floating = useFloating(menu, true);
  const { viewportRef, onKeyDown, drill } = useDrilldown(open, menu.onMenuKeyDown);
  const panelRef = useRef<HTMLDivElement>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef, floatingRef: rootRef, session: floating.session });
  /** 마지막으로 연 곡과 자리. 닫히는 동안에도 사라지는 패널에 내용이 남도록 닫은 뒤에도 둔다. */
  const [shown, setShown] = useState<{ track: Track; place: MenuPlace } | null>(null);
  const info = useTrackMenuInfo(shown?.track.videoId ?? null, floating.session, open);
  const close = useCallback(() => setOpen(false), [setOpen]);

  useImperativeHandle(ref, () => ({
    open: (track, origin) => {
      if (!(origin instanceof HTMLButtonElement)) {
        setShown({ track, place: placeMenu(origin) });
        floating.show(document.elementFromPoint(origin.x, origin.y), null);
        return;
      }
      // 위로 펼친 메뉴는 버튼을 덮지 않는다. 그 버튼을 다시 누르면 닫는다.
      if (open && buttonRef.current === origin) {
        setOpen(false);
        return;
      }
      setShown({ track, place: placeMenu(origin) });
      floating.show(origin, origin);
    },
  }));

  if (!shown) return <div ref={rootRef} popover="manual" className={`${topbar.menuAnchor} ${topbar.floating}`} />;
  const { track, place } = shown;

  return (
    <div ref={rootRef} popover="manual" className={`${topbar.menuAnchor} ${topbar.floating}`} {...menuPlaceProps(place)}>
      {place.side ? null : (
        // 패널이 덮은 "…" 버튼 자리에 대신 그리는 닫기 버튼. 키보드는 Esc로 닫으므로 Tab 순서에는 넣지 않는다.
        <button type="button" className={topbar.floatingClose} aria-label="닫기" tabIndex={-1} hidden={!open} onClick={close}>
          <MoreHorizontalIcon />
        </button>
      )}
      {/* 닫힐 때도 사라지는 애니메이션을 보이도록 늘 그려 두고 hidden으로 숨긴다. 다시 열 때마다 새로 그린다(Floating.session). */}
      <div
        key={floating.session}
        ref={panelRef}
        id={menuId}
        role="menu"
        aria-label={`${track.title} 메뉴`}
        className={`${topbar.morph} ${topbar.menu}`}
        hidden={!open}
        onKeyDown={(event) => {
          onKeyDown(event);
          // Esc는 이 메뉴만 닫는다. 현재 재생목록 패널 안에서 연 메뉴라면 패널까지 닫히지 않도록, 문서에서 Esc를 듣는 쪽(useMenu)이
          // 지나치게 표시해 둔다(preventDefault).
          if (event.key !== "Escape" || event.defaultPrevented || event.nativeEvent.isComposing) return;
          event.preventDefault();
          close();
        }}
        // 메뉴 위에서 오른쪽 클릭하면 브라우저 메뉴가 겹쳐 뜬다.
        onContextMenu={(event) => event.preventDefault()}
      >
        <div ref={viewportRef} className={topbar.menuViewport}>
          <div className={topbar.menuView} {...drill.view(0)}>
            <p className={`${topbar.menuTitle} ${topbar.reveal}`} style={revealOrder(0)} aria-hidden="true">
              <span className={topbar.menuTitleText}>
                <MarqueeText text={track.title} singleLine />
              </span>
            </p>
            <div className={`${topbar.menuItems} ${scrollFade.fade}`}>
              {/* 그 곡 하나로 현재 재생목록을 새로 시작한다. YouTube Music이 그 곡에 이어 주는 곡들이 목록에 붙는다(NowPlaying의 startMix). */}
              <button
                type="button"
                role="menuitem"
                tabIndex={-1}
                className={`${topbar.item} ${topbar.reveal}`}
                style={revealOrder(1)}
                onClick={() => {
                  startMix(track);
                  close();
                }}
              >
                <MixIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>믹스 시작</span>
              </button>
              <QueueItems track={track} onDone={close} fromQueue={fromQueue} />
              <LikeItem track={track} onDone={close} />
              <TrackAccountItems track={track} info={info} order={5} onDone={close} />
              <button
                {...drill.enterProps(1)}
                type="button"
                role="menuitem"
                aria-haspopup="menu"
                tabIndex={-1}
                className={`${topbar.item} ${topbar.reveal}`}
                style={revealOrder(7)}
              >
                <PlaylistIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>플레이리스트에 담기</span>
                <ChevronRightIcon className={topbar.itemEnd} />
              </button>
              {withLyrics ? (
                <button
                  type="button"
                  role="menuitem"
                  tabIndex={-1}
                  className={`${topbar.item} ${topbar.reveal}`}
                  style={revealOrder(8)}
                  onClick={() => {
                    close();
                    void exportLyrics(track);
                  }}
                >
                  <DownloadIcon className={topbar.itemIcon} />
                  <span className={topbar.itemLabel}>가사 내보내기</span>
                </button>
              ) : null}
              <TrackGoItems track={track} info={info} order={withLyrics ? 9 : 8} onDone={close} onNavigate={onNavigate} />
              <RemovalItem
                track={track}
                fromPlaylistId={fromPlaylistId}
                fromQueue={fromQueue}
                onRemoveFromHistory={onRemoveFromHistory}
                onDone={close}
              />
            </div>
          </div>
          <PlaylistPicker track={track} drill={drill} exceptId={fromPlaylistId} onDone={close} />
        </div>
      </div>
    </div>
  );
});

function RemovalItem({
  track,
  fromPlaylistId,
  fromQueue,
  onRemoveFromHistory,
  onDone,
}: {
  track: Track;
  fromPlaylistId?: string;
  fromQueue: boolean;
  onRemoveFromHistory?: (track: Track) => void;
  onDone: () => void;
}) {
  if (fromPlaylistId !== undefined) {
    return (
      <button
        type="button"
        role="menuitem"
        tabIndex={-1}
        className={`${topbar.item} ${topbar.itemDanger} ${topbar.reveal}`}
        style={revealOrder(13)}
        onClick={() => {
          void removeFromPlaylist(fromPlaylistId, track);
          onDone();
        }}
      >
        <TrashIcon className={topbar.itemIcon} />
        <span className={topbar.itemLabel}>이 플레이리스트에서 삭제</span>
      </button>
    );
  }
  if (fromQueue) return <QueueRemovalItem track={track} onDone={onDone} />;
  if (onRemoveFromHistory) {
    return (
      <button
        type="button"
        role="menuitem"
        tabIndex={-1}
        className={`${topbar.item} ${topbar.itemDanger} ${topbar.reveal}`}
        style={revealOrder(13)}
        onClick={() => {
          onRemoveFromHistory(track);
          onDone();
        }}
      >
        <TrashIcon className={topbar.itemIcon} />
        <span className={topbar.itemLabel}>기록에서 삭제</span>
      </button>
    );
  }
  return null;
}

function QueueRemovalItem({ track, onDone }: { track: Track; onDone: () => void }) {
  const queue = useQueue();
  const { editQueue } = useNowPlaying();
  const at = queueIndexOf(queue.tracks, track);
  if (at === queue.index || (at === -1 && !queue.upcoming.includes(track))) return null;
  const queued = at !== -1;
  return (
    <button
      type="button"
      role="menuitem"
      tabIndex={-1}
      className={`${topbar.item} ${topbar.itemDanger} ${topbar.reveal}`}
      style={revealOrder(13)}
      onClick={() => {
        editQueue((current) => withoutTrack(current, track.videoId, track));
        onDone();
      }}
    >
      <TrashIcon className={topbar.itemIcon} />
      <span className={topbar.itemLabel}>{queued ? "현재 재생목록에서 삭제" : "자동 재생에서 삭제"}</span>
    </button>
  );
}

/**
 * 현재 재생목록에 넣는 두 가지. 이미 그 자리에 있으면 눌러도 아무 일이 없고, 이름이 지금 상태를 말한다.
 * 그런 항목도 화살표로는 지나갈 수 있게 disabled 대신 aria-disabled로 둔다.
 * 현재 재생목록의 줄에서 연 메뉴(fromQueue && inQueue)에는 "현재 재생목록에 추가"가 없다. 이미 그 목록의 곡이다.
 */
function QueueItems({ track, onDone, fromQueue }: { track: Track; onDone: () => void; fromQueue: boolean }) {
  const queue = useQueue();
  const { tracks, index, upcoming } = queue;
  const { queueNext, queueLast } = useNowPlaying();
  const at = fromQueue ? queueIndexOf(tracks, track) : nextTrackIndex(queue, track);
  if (fromQueue && at === -1 && !upcoming.includes(track)) return null;
  const isCurrent = at !== -1 && at === index;
  const isNext = at === index + 1;
  const inQueue = fromQueue ? at !== -1 : tracks.some((candidate) => candidate.videoId === track.videoId);
  const listed = fromQueue && inQueue;

  return (
    <>
      <button
        type="button"
        role="menuitem"
        aria-disabled={isCurrent || isNext}
        tabIndex={-1}
        className={`${topbar.item} ${topbar.reveal}`}
        style={revealOrder(2)}
        onClick={() => {
          if (isCurrent || isNext) return;
          queueNext(track);
          onDone();
        }}
      >
        {isNext ? <CheckIcon className={topbar.itemIcon} /> : <QueueIcon className={topbar.itemIcon} />}
        <span className={topbar.itemLabel}>{isCurrent ? "지금 재생 중" : isNext ? "다음 곡으로 추가됨" : "다음에 재생"}</span>
      </button>
      {listed ? null : (
        <button
          type="button"
          role="menuitem"
          aria-disabled={inQueue}
          tabIndex={-1}
          className={`${topbar.item} ${topbar.reveal}`}
          style={revealOrder(3)}
          onClick={() => {
            if (inQueue) return;
            queueLast([track]);
            onDone();
          }}
        >
          {inQueue ? <CheckIcon className={topbar.itemIcon} /> : <PlusIcon className={topbar.itemIcon} />}
          <span className={topbar.itemLabel}>{inQueue ? "현재 재생목록에 추가됨" : "현재 재생목록에 추가"}</span>
        </button>
      )}
    </>
  );
}

/** 좋아요를 켜고 끄는 항목. 누른 곡이면 하트가 채워지고 이름이 "좋아요 취소"가 된다. */
function LikeItem({ track, onDone }: { track: Track; onDone: () => void }) {
  const liked = useLiked(track.videoId);
  return (
    <button
      type="button"
      role="menuitem"
      tabIndex={-1}
      className={`${topbar.item} ${topbar.reveal}`}
      style={revealOrder(4)}
      onClick={() => {
        toggleLike(track);
        onDone();
      }}
    >
      <HeartIcon solid={liked} className={topbar.itemIcon} />
      <span className={topbar.itemLabel}>{liked ? "좋아요 취소" : "좋아요"}</span>
    </button>
  );
}
