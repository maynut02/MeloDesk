import { CloseOnPathnameChange } from "@/router";
import { lazy, memo, Suspense, useCallback, useMemo, useRef, useState } from "react";
import {
  ChevronRightIcon,
  DownloadIcon,
  InfoIcon,
  LyricsIcon,
  MoreHorizontalIcon,
  PlaylistIcon,
  TimerIcon,
  TranslationIcon,
  TrashIcon,
} from "@/components/icons";
import button from "@/components/Button.module.css";
import { exportLyrics } from "@/lib/lyricsExport";
import { MarqueeText } from "@/components/MarqueeText";
import scrollFade from "@/components/ScrollFade.module.css";
import { menuPlaceProps, placeMenu, type MenuPlace } from "@/components/topbar/floatingPlace";
import { useMorphDuration } from "@/components/topbar/morphDuration";
import { revealOrder } from "@/components/topbar/reveal";
import { useDrilldown } from "@/components/topbar/useDrilldown";
import { useFloating } from "@/components/topbar/useFloating";
import { useMenu } from "@/components/topbar/useMenu";
import topbar from "@/components/topbar/TopBar.module.css";
import { PlaylistPicker } from "@/components/tracks/PlaylistPicker";
import { TrackAccountItems, TrackGoItems, useTrackMenuInfo } from "@/components/tracks/TrackMusicItems";
import type { Song } from "@/lib/song";
import { resolveFallbackArtistId } from "@/lib/trackMenuLogic";
import type { LyricsTab } from "./LyricsDialog";
import { useSongTrack } from "./useSongTrack";
import { useDialogMounted } from "./useSongWhileOpen";

const SongInfoDialog = lazy(() => import("./SongInfoDialog").then((mod) => ({ default: mod.SongInfoDialog })));

type Props = {
  song: Song;
  /** 가사 창을 그 탭으로 연다. */
  onEditLyrics: (tab: LyricsTab) => void;
  /** 싱크 조절 창을 연다. */
  onAdjustSync: () => void;
  /** 번역 추가·수정 창을 연다. */
  onEditTranslation: () => void;
  /** 가사 삭제를 묻는 창을 연다. */
  onDeleteLyrics: () => void;
};

/**
 * 곡 제목 옆 "…" 메뉴. 설정 메뉴와 같은 펼침 패널을 쓴다. "플레이리스트에 담기"는 같은 패널 안의 하위 화면이다.
 * 위쪽은 곡 정보와 YouTube Music 계정 항목(플레이리스트에 담기, 싫어요, 보관함에 저장), 가운데는 구분선 아래 앱 전용 가사
 * 항목들(추가·변경, 싱크, 번역, 삭제), 맨 아래는 이동·공유 항목(앨범·아티스트로 이동, 공유, 고정)으로 나눈다.
 * 가사 항목은 지금 가사로 할 수 있는 것만 보인다.
 *
 * 버튼이 화면 가운데쯤에 있어 긴 메뉴가 아래로는 다 들어가지 않는다. 그래서 곡 줄의 메뉴(TrackMenu)처럼 최상위 층에 띄워
 * (useFloating), 아래에 자리가 있으면 버튼이 그대로 커져 펼쳐지고 없으면 버튼 위로 펼친다(floatingPlace).
 */
export const SongMenu = memo(function SongMenu({
  song,
  onEditLyrics,
  onAdjustSync,
  onEditTranslation,
  onDeleteLyrics,
}: Props) {
  const menu = useMenu();
  const { open, setOpen, rootRef, buttonRef, menuId } = menu;
  const floating = useFloating(menu, true);
  const { viewportRef, onKeyDown, drill } = useDrilldown(open, menu.onMenuKeyDown);
  const panelRef = useRef<HTMLDivElement>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef, floatingRef: rootRef, session: floating.session });
  /** 마지막으로 연 자리. 닫히는 동안에도 사라지는 패널이 제자리에 남도록 닫은 뒤에도 둔다. */
  const [place, setPlace] = useState<MenuPlace | null>(null);
  const [infoOpen, setInfoOpen] = useState(false);
  const infoMounted = useDialogMounted(infoOpen);
  const hasLyrics = song.lines.length > 0;
  const hasAnyLyrics = hasLyrics || (song.musicLyrics?.lines.length ?? 0) > 0;
  const hasTranslation = useMemo(() => song.lines.some((line) => line.translation), [song.lines]);
  /** 시각 없는 가사가 보이고 있는지(저장한 것이든 YouTube Music이 주는 것이든). 그 글에 싱크를 맞출 수 있다. */
  const unsynced = hasLyrics ? !song.lyricsSynced : song.musicLyrics !== undefined && !song.musicLyrics.synced;
  // 대화상자를 연 메뉴 항목은 이미 숨었으니, 닫으면 메뉴 버튼으로 초점을 돌린다.
  const closeInfo = useCallback(() => {
    setInfoOpen(false);
    buttonRef.current?.focus();
  }, [buttonRef]);
  const close = useCallback(() => setOpen(false), [setOpen]);
  /** 처음 화면의 항목 하나에 펼쳐 넣을 것. 누르면 메뉴를 닫고 그 일을 한다. */
  const item = (order: number, run: () => void, danger = false) => ({
    type: "button" as const,
    role: "menuitem",
    tabIndex: -1,
    className: `${topbar.item} ${danger ? `${topbar.itemDanger} ` : ""}${topbar.reveal}`,
    style: revealOrder(order),
    onClick: () => {
      close();
      run();
    },
  });
  /** 플레이리스트에 담을 곡 */
  const track = useSongTrack(song);
  const info = useTrackMenuInfo(track.videoId, floating.session, open);
  const fallbackAlbumId = song.info?.albumId ?? null;
  const fallbackArtistId = useMemo(
    () => resolveFallbackArtistId(song.artists, song.info?.artistIds),
    [song.artists, song.info?.artistIds],
  );

  const hasSyncItem = unsynced || hasLyrics;
  const translationOrder = hasSyncItem ? 8 : 7;
  const goOrder = hasLyrics ? 11 : hasAnyLyrics ? translationOrder + 2 : 7;

  return (
    <>
      {/* 주소가 바뀌면 닫는다(재생 화면을 접음, 다른 곡으로 넘어감). 열려 있을 때만 경로를 구독한다. */}
      {open ? <CloseOnPathnameChange onClose={close} /> : null}
      <div className={topbar.menuAnchor}>
        <button
          type="button"
          className={`${button.icon} ${button.filled} ${button.muted} ${topbar.menuButton}`}
          aria-label="더보기"
          data-tooltip=""
          aria-haspopup="menu"
          aria-controls={menuId}
          onClick={(event) => {
            const trigger = event.currentTarget;
            // 위로 펼친 메뉴는 버튼을 덮지 않는다. 그 버튼을 다시 누르면 닫는다.
            if (open) {
              close();
              return;
            }
            setPlace(placeMenu(trigger));
            floating.show(trigger, trigger);
          }}
        >
          <MoreHorizontalIcon />
        </button>
      </div>
      <div
        ref={rootRef}
        popover="manual"
        className={`${topbar.menuAnchor} ${topbar.floating}`}
        {...(place ? menuPlaceProps(place) : null)}
      >
        {place && !place.side ? (
          // 패널이 덮은 "…" 버튼 자리에 대신 그리는 닫기 버튼. 키보드는 Esc로 닫으므로 Tab 순서에는 넣지 않는다.
          <button
            type="button"
            className={topbar.floatingClose}
            style={{ fontSize: "var(--icon-md)" }}
            aria-label="닫기"
            tabIndex={-1}
            hidden={!open}
            onClick={close}
          >
            <MoreHorizontalIcon />
          </button>
        ) : null}
        {/* 닫힐 때도 사라지는 애니메이션을 보이도록 늘 그려 두고 hidden으로 숨긴다. 다시 열 때마다 새로 그린다(Floating.session). */}
        {place ? (
          <div
            key={floating.session}
            ref={panelRef}
            id={menuId}
            role="menu"
            aria-label="곡 메뉴"
            className={`${topbar.morph} ${topbar.menu}`}
            hidden={!open}
            onKeyDown={onKeyDown}
          >
            <div ref={viewportRef} className={topbar.menuViewport}>
              <div className={topbar.menuView} {...drill.view(0)}>
                <p className={`${topbar.menuTitle} ${topbar.reveal}`} style={revealOrder(0)} aria-hidden="true">
                  <span className={topbar.menuTitleText}>
                    <MarqueeText text={song.title} singleLine />
                  </span>
                </p>
                <div className={`${topbar.menuItems} ${scrollFade.fade}`}>
                  <button {...item(1, () => setInfoOpen(true))}>
                    <InfoIcon className={topbar.itemIcon} />
                    <span className={topbar.itemLabel}>곡 정보</span>
                  </button>
                  <button
                    {...drill.enterProps(1)}
                    type="button"
                    role="menuitem"
                    aria-haspopup="menu"
                    tabIndex={-1}
                    className={`${topbar.item} ${topbar.reveal}`}
                    style={revealOrder(2)}
                  >
                    <PlaylistIcon className={topbar.itemIcon} />
                    <span className={topbar.itemLabel}>플레이리스트에 담기</span>
                    <ChevronRightIcon className={topbar.itemEnd} />
                  </button>
                  <TrackAccountItems track={track} info={info} order={3} onDone={close} />
                  <div role="separator" className={`${topbar.menuDivider} ${topbar.reveal}`} style={revealOrder(5)} />
                  <button {...item(6, () => onEditLyrics("search"))}>
                    <LyricsIcon className={topbar.itemIcon} />
                    <span className={topbar.itemLabel}>{hasLyrics ? "가사 변경" : "가사 추가"}</span>
                  </button>
                  {unsynced ? (
                    <button {...item(7, () => onEditLyrics("sync"))}>
                      <TimerIcon className={topbar.itemIcon} />
                      <span className={topbar.itemLabel}>싱크 맞추기</span>
                    </button>
                  ) : hasLyrics ? (
                    <button {...item(7, onAdjustSync)}>
                      <TimerIcon className={topbar.itemIcon} />
                      <span className={topbar.itemLabel}>싱크 조절</span>
                    </button>
                  ) : null}
                  {/* 저장된 가사뿐 아니라 YouTube Music 기본 가사에도 바로 번역을 추가할 수 있다. 삭제는 저장된 가사가 있을 때만 보인다. */}
                  {hasAnyLyrics ? (
                    <button {...item(translationOrder, onEditTranslation)}>
                      <TranslationIcon className={topbar.itemIcon} />
                      <span className={topbar.itemLabel}>{hasTranslation ? "번역 수정" : "번역 추가"}</span>
                    </button>
                  ) : null}
                  {hasAnyLyrics ? (
                    <button {...item(translationOrder + 1, () => {
                      const lines = hasLyrics ? song.lines : song.musicLyrics!.lines;
                      void exportLyrics(track, { synced: !unsynced, lines });
                    })}>
                      <DownloadIcon className={topbar.itemIcon} />
                      <span className={topbar.itemLabel}>가사 내보내기</span>
                    </button>
                  ) : null}
                  {hasLyrics ? (
                    <button {...item(10, onDeleteLyrics, true)}>
                      <TrashIcon className={topbar.itemIcon} />
                      <span className={topbar.itemLabel}>가사 삭제</span>
                    </button>
                  ) : null}
                  <TrackGoItems
                    track={track}
                    info={info}
                    order={goOrder}
                    onDone={close}
                    fallbackAlbumId={fallbackAlbumId}
                    fallbackArtistId={fallbackArtistId}
                  />
                </div>
              </div>
              <PlaylistPicker track={track} drill={drill} onDone={close} />
            </div>
          </div>
        ) : null}
      </div>
      {infoMounted ? (
        <Suspense fallback={null}>
          <SongInfoDialog song={song} open={infoOpen} onClose={closeInfo} />
        </Suspense>
      ) : null}
    </>
  );
});
