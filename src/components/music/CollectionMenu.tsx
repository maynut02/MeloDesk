import { memo, useEffect, useImperativeHandle, useRef, useState, type KeyboardEvent, type MouseEvent, type Ref } from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import {
  BookmarkIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  LinkIcon,
  PencilIcon,
  PlayIcon,
  PlusIcon,
  ShuffleIcon,
  TrashIcon,
  UserIcon,
} from "@/components/icons";
import { MarqueeText } from "@/components/MarqueeText";
import scrollFade from "@/components/ScrollFade.module.css";
import { useNowPlaying } from "@/components/player/nowPlayingContext";
import { menuPlaceProps, placeMenu, type MenuPlace } from "@/components/topbar/floatingPlace";
import { useMorphDuration } from "@/components/topbar/morphDuration";
import { revealOrder } from "@/components/topbar/reveal";
import topbar from "@/components/topbar/TopBar.module.css";
import { useDrilldown } from "@/components/topbar/useDrilldown";
import { useFloating } from "@/components/topbar/useFloating";
import { useMenu } from "@/components/topbar/useMenu";
import controls from "@/components/tracks/controls.module.css";
import { api } from "@/lib/api";
import { copyText } from "@/lib/clipboard";
import { deletePlaylist, loadCollection, renamePlaylist, setSaved } from "@/lib/library";
import { LIKED_PLAYLIST_ID, MAX_PLAYLIST_NAME_LENGTH, type MusicCollection } from "@/lib/music";
import { shuffled } from "@/lib/queue";
import { musicHref } from "@/lib/routes";
import type { Track } from "@/lib/song";
import { showToast } from "@/lib/toast";
import { musicShareUrl } from "@/lib/youtube";
import { useRouter } from "@/router";

/** 메뉴를 열 때 받는 것: 계정 보관함에 저장돼 있는지, 내 플레이리스트인지, 앨범의 아티스트 */
type CollectionInfo = Pick<MusicCollection, "saved" | "editable" | "artistRuns">;

/** 메뉴를 여는 앨범이나 플레이리스트. `editable`은 내가 만든 플레이리스트다(이름 바꾸기와 삭제가 생긴다). */
export type CollectionMenuTarget = { kind: MusicCollection["kind"]; id: string; title: string; editable?: boolean };

export type CollectionMenuHandle = {
  /** 이 앨범·플레이리스트의 메뉴를 그 자리(화면 좌표)에서 연다. */
  open: (target: CollectionMenuTarget, at: { x: number; y: number }) => void;
};

/** 하위 화면에 보일 것 */
type Sub = "rename" | "delete";
const SUB_TITLES: Record<Sub, string> = { rename: "이름 바꾸기", delete: "플레이리스트 삭제" };

/**
 * 메뉴를 열 때 그 앨범·플레이리스트가 계정 보관함에 저장돼 있는지와 앨범의 아티스트를 받는다. 받는 중이면 null이다.
 * `session`은 메뉴를 열 때마다 달라지는 값이다.
 */
function useCollectionInfo(target: CollectionMenuTarget | null, session: number, open: boolean): CollectionInfo | null {
  const [result, setResult] = useState<{ key: string; info: CollectionInfo } | null>(null);
  const kind = target?.kind;
  const id = target?.id;
  const key = `${kind}:${id}:${session}`;

  useEffect(() => {
    if (!open || !kind || !id) return;
    let stale = false;
    (kind === "album" ? api.album(id) : api.playlist(id)).then(
      (collection) => {
        if (!stale) setResult({ key, info: { saved: collection.saved, editable: collection.editable, artistRuns: collection.artistRuns } });
      },
      // 받지 못하면 그 항목이 꺼진 채로 남는다.
      () => {},
    );
    return () => {
      stale = true;
    };
  }, [kind, id, key, open]);

  return result?.key === key ? result.info : null;
}

/**
 * 앨범·플레이리스트의 카드나 줄을 오른쪽 클릭해 여는 메뉴. 그 화면으로 들어가지 않고 재생, 셔플 재생, 현재 재생목록에 추가를 하고
 * (곡 목록은 고를 때 받는다), 계정 보관함에 저장하거나 빼고, 링크를 복사한다. 앨범이면 그 아티스트의 화면으로 가는 항목이 있다
 * (아티스트가 여럿이면 첫 아티스트). 내가 만든 플레이리스트면 보관함 항목 대신 이름 바꾸기와 삭제(한 번 더 묻는다)가 있다.
 * 둘은 같은 패널 안의 하위 화면이고 계정에 그대로 적힌다.
 * 곡 줄의 메뉴(TrackMenu)와 같은 패널을 최상위 층에 띄운다(useFloating). 목록에 하나만 두고 연 것에 따라 내용을 바꾼다.
 */
export const CollectionMenu = memo(function CollectionMenu({
  ref,
  onNavigate,
}: {
  ref: Ref<CollectionMenuHandle>;
  /** 아티스트 화면으로 갈 때 부른다. 이 메뉴를 띄운 패널(검색칸 목록)을 닫는 데 쓴다. */
  onNavigate?: () => void;
}) {
  const { playTracks, queueLast } = useNowPlaying();
  const router = useRouter();
  const menu = useMenu();
  const { open, setOpen, rootRef, buttonRef, menuId } = menu;
  const floating = useFloating(menu, true);
  const { viewportRef, onKeyDown, drill } = useDrilldown(open, menu.onMenuKeyDown);
  const panelRef = useRef<HTMLDivElement>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef, floatingRef: rootRef, session: floating.session });
  /** 마지막으로 연 것(열 때의 모습)과 자리. 닫히는 동안에도(지운 뒤에도) 사라지는 패널에 내용이 남도록 닫은 뒤에도 둔다. */
  const [shown, setShown] = useState<{ target: CollectionMenuTarget; place: MenuPlace } | null>(null);
  const [sub, setSub] = useState<Sub>("rename");
  const info = useCollectionInfo(shown?.target ?? null, floating.session, open);
  const saved = info?.saved ?? null;
  const artistId = info?.artistRuns.find((run) => run.id !== null)?.id ?? null;

  useImperativeHandle(ref, () => ({
    open: (target, at) => {
      setShown({ target, place: placeMenu(at) });
      floating.show(document.elementFromPoint(at.x, at.y), null);
    },
  }));

  if (!shown) return <div ref={rootRef} popover="manual" className={`${topbar.menuAnchor} ${topbar.floating}`} />;
  const { kind, id, title } = shown.target;
  const editable = shown.target.editable ?? info?.editable ?? false;
  const close = () => setOpen(false);
  const item = (index: number, run: () => void, disabled = false) => ({
    type: "button" as const,
    role: "menuitem",
    "aria-disabled": disabled,
    tabIndex: -1,
    className: `${topbar.item} ${topbar.reveal}`,
    style: revealOrder(index),
    onClick: () => {
      if (disabled) return;
      close();
      run();
    },
  });
  /** 곡 목록을 받아서 하는 항목. 메뉴는 바로 닫고, 받는 대로 한다. */
  const action = (index: number, run: (tracks: Track[]) => void) =>
    item(index, () => {
      void loadCollection(kind, id).then((collection) => {
        if (collection) run(collection.tracks);
      });
    });
  /** 하위 화면을 여는 항목. 무엇을 보일지 정하고 연다. */
  const enter = drill.enterProps(1);
  const enterSub = (which: Sub) => ({
    onClick: (event: MouseEvent<HTMLElement>) => {
      setSub(which);
      enter.onClick(event);
    },
    onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
      if (event.key === "ArrowRight") setSub(which);
      enter.onKeyDown(event);
    },
  });
  /** 내 플레이리스트와 좋아요 표시한 음악은 보관함에 저장하는 것이 아니다. */
  const savable = !editable && !(kind === "playlist" && id === LIKED_PLAYLIST_ID);

  return (
    <div ref={rootRef} popover="manual" className={`${topbar.menuAnchor} ${topbar.floating}`} {...menuPlaceProps(shown.place)}>
      {/* 닫힐 때도 사라지는 애니메이션을 보이도록 늘 그려 두고 hidden으로 숨긴다. 다시 열 때마다 새로 그린다(Floating.session). */}
      <div
        key={floating.session}
        ref={panelRef}
        id={menuId}
        role="menu"
        aria-label={`${title} 메뉴`}
        className={`${topbar.morph} ${topbar.menu}`}
        hidden={!open}
        onKeyDown={onKeyDown}
        // 메뉴 위에서 오른쪽 클릭하면 브라우저 메뉴가 겹쳐 뜬다.
        onContextMenu={(event) => event.preventDefault()}
      >
        <div ref={viewportRef} className={topbar.menuViewport}>
          <div className={topbar.menuView} {...drill.view(0)}>
            <p className={`${topbar.menuTitle} ${topbar.reveal}`} style={revealOrder(0)} aria-hidden="true">
              <span className={topbar.menuTitleText}>
                <MarqueeText text={title} singleLine />
              </span>
            </p>
            <div className={`${topbar.menuItems} ${scrollFade.fade}`}>
              <button {...action(1, (tracks) => playTracks(tracks, 0))}>
                <PlayIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>재생</span>
              </button>
              <button {...action(2, (tracks) => playTracks(shuffled(tracks), 0))}>
                <ShuffleIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>셔플 재생</span>
              </button>
              <button {...action(3, (tracks) => queueLast(tracks))}>
                <PlusIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>현재 재생목록에 추가</span>
              </button>
              {/* 받는 중이면 꺼 둔다. 그런 항목도 화살표로는 지나갈 수 있게 disabled 대신 aria-disabled로 둔다. */}
              {savable ? (
                <button {...item(4, () => void setSaved(kind, id, !saved), saved === null)} aria-busy={info === null || undefined}>
                  <BookmarkIcon solid={saved === true} className={topbar.itemIcon} />
                  <span className={topbar.itemLabel}>{saved ? "보관함에서 삭제" : "보관함에 저장"}</span>
                </button>
              ) : null}
              {/* 받는 중이거나 아티스트 화면이 없는 앨범이면 꺼 둔다. */}
              {kind === "album" ? (
                <button
                  {...item(
                    5,
                    () => {
                      if (!artistId) return;
                      onNavigate?.();
                      router.push(musicHref({ kind: "artist", id: artistId }));
                    },
                    artistId === null,
                  )}
                  aria-busy={info === null || undefined}
                >
                  <UserIcon className={topbar.itemIcon} />
                  <span className={topbar.itemLabel}>아티스트 페이지로 이동</span>
                </button>
              ) : null}
              {/* 메뉴는 바로 닫히므로 알림이 없으면 복사됐는지 알 길이 없다. */}
              <button
                {...item(6, () => {
                  void copyText(musicShareUrl({ kind, id })).then((copied) => showToast(copied ? "링크가 복사되었습니다" : "복사에 실패했습니다"));
                })}
              >
                <LinkIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>공유</span>
              </button>
              {editable ? (
                <>
                  <button
                    {...enterSub("rename")}
                    type="button"
                    role="menuitem"
                    aria-haspopup="menu"
                    tabIndex={-1}
                    className={`${topbar.item} ${topbar.reveal}`}
                    style={revealOrder(7)}
                  >
                    <PencilIcon className={topbar.itemIcon} />
                    <span className={topbar.itemLabel}>이름 바꾸기</span>
                    <ChevronRightIcon className={topbar.itemEnd} />
                  </button>
                  <button
                    {...enterSub("delete")}
                    type="button"
                    role="menuitem"
                    aria-haspopup="menu"
                    tabIndex={-1}
                    className={`${topbar.item} ${topbar.itemDanger} ${topbar.reveal}`}
                    style={revealOrder(8)}
                  >
                    <TrashIcon className={topbar.itemIcon} />
                    <span className={topbar.itemLabel}>삭제</span>
                    <ChevronRightIcon className={topbar.itemEnd} />
                  </button>
                </>
              ) : null}
            </div>
          </div>

          <div role="group" aria-label={SUB_TITLES[sub]} className={`${topbar.menuView} ${scrollFade.fade}`} {...drill.view(1)}>
            <div className={topbar.menuBackRow}>
              <button type="button" role="menuitem" tabIndex={-1} className={topbar.menuBack} onClick={drill.back}>
                <ChevronLeftIcon />
                <span className={topbar.menuTitleText}>{SUB_TITLES[sub]}</span>
              </button>
            </div>
            {sub === "rename" ? (
              <form
                className={`${topbar.menuBox} ${controls.form} ${group.group}`}
                onSubmit={(event) => {
                  event.preventDefault();
                  void renamePlaylist(id, String(new FormData(event.currentTarget).get("name") ?? ""));
                  close();
                }}
                onKeyDown={(event) => {
                  // Tab은 메뉴로 올려 보내 다른 항목에서처럼 메뉴를 닫는다. 나머지 키는 이름을 치는 데 쓰므로 메뉴(화살표로 항목 옮기기,
                  // ←로 뒤로 가기)로 올려 보내지 않는다.
                  if (event.key === "Tab") return;
                  event.stopPropagation();
                  // Esc는 처음 화면으로 돌아간다(메뉴는 preventDefault한 Esc를 지나친다). 한글 조합을 취소하는 Esc는 건드리지 않는다.
                  if (event.key !== "Escape" || event.nativeEvent.isComposing) return;
                  event.preventDefault();
                  drill.back();
                }}
              >
                <input
                  className={controls.input}
                  name="name"
                  defaultValue={title}
                  maxLength={MAX_PLAYLIST_NAME_LENGTH}
                  aria-label="플레이리스트 이름"
                  autoComplete="off"
                  onFocus={(event) => event.currentTarget.select()}
                />
                <button type="submit" className={`${button.pill} ${button.primary}`}>
                  저장
                </button>
              </form>
            ) : (
              <div className={`${topbar.menuBox} ${topbar.menuConfirm}`}>
                <p>YouTube Music 계정에서 삭제됩니다. 복구할 수 없습니다.</p>
                <div className={group.group}>
                  <button type="button" role="menuitem" tabIndex={-1} className={button.pill} onClick={drill.back}>
                    취소
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    tabIndex={-1}
                    className={`${button.pill} ${button.danger}`}
                    onClick={() => {
                      void deletePlaylist(id);
                      close();
                    }}
                  >
                    삭제
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
});
