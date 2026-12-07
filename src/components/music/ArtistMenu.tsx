import { memo, useImperativeHandle, useRef, useState, type Ref } from "react";
import { LinkIcon, MixIcon, PlayIcon, UserIcon } from "@/components/icons";
import { MarqueeText } from "@/components/MarqueeText";
import { useNowPlaying } from "@/components/player/nowPlayingContext";
import scrollFade from "@/components/ScrollFade.module.css";
import { menuPlaceProps, placeMenu, type MenuPlace } from "@/components/topbar/floatingPlace";
import { useMorphDuration } from "@/components/topbar/morphDuration";
import { revealOrder } from "@/components/topbar/reveal";
import topbar from "@/components/topbar/TopBar.module.css";
import { useFloating } from "@/components/topbar/useFloating";
import { useMenu } from "@/components/topbar/useMenu";
import { api } from "@/lib/api";
import { copyText } from "@/lib/clipboard";
import { musicHref } from "@/lib/routes";
import { showToast } from "@/lib/toast";
import { musicShareUrl } from "@/lib/youtube";
import { useRouter } from "@/router";

export type ArtistMenuTarget = { id: string; title: string };

export type ArtistMenuHandle = {
  open: (target: ArtistMenuTarget, at: { x: number; y: number }) => void;
};

/** 아티스트 카드를 오른쪽 클릭했을 때 열리는 메뉴: 아티스트 페이지, 인기곡 재생, 믹스 시작, 공유 */
export const ArtistMenu = memo(function ArtistMenu({ ref }: { ref: Ref<ArtistMenuHandle> }) {
  const { playTracks, startMix } = useNowPlaying();
  const router = useRouter();
  const menu = useMenu();
  const { open, setOpen, rootRef, buttonRef, menuId } = menu;
  const floating = useFloating(menu, true);
  const panelRef = useRef<HTMLDivElement>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef, floatingRef: rootRef, session: floating.session });
  const [shown, setShown] = useState<{ target: ArtistMenuTarget; place: MenuPlace } | null>(null);

  useImperativeHandle(ref, () => ({
    open: (target, at) => {
      setShown({ target, place: placeMenu(at) });
      floating.show(document.elementFromPoint(at.x, at.y), null);
    },
  }));

  if (!shown) return <div ref={rootRef} popover="manual" className={`${topbar.menuAnchor} ${topbar.floating}`} />;
  const { id, title } = shown.target;
  const close = () => setOpen(false);
  const item = (index: number, run: () => void) => ({
    type: "button" as const,
    role: "menuitem",
    tabIndex: -1,
    className: `${topbar.item} ${topbar.reveal}`,
    style: revealOrder(index),
    onClick: () => {
      close();
      run();
    },
  });

  const playTopSongs = () => {
    void api.artist(id).then(
      (artist) => {
        if (artist.songs.length > 0) {
          const topSongsPlaylistId = artist.songsMore?.kind === "playlist" ? artist.songsMore.id : null;
          playTracks(
            artist.songs,
            0,
            topSongsPlaylistId ? () => api.playlist(topSongsPlaylistId).then((c) => c.tracks) : undefined,
          );
        } else {
          showToast("재생할 인기곡이 없습니다");
        }
      },
      () => showToast("아티스트를 불러올 수 없습니다"),
    );
  };

  const startArtistMix = () => {
    void api.artist(id).then(
      (artist) => {
        if (artist.radioId) {
          void api.radio(artist.radioId, artist.radioParams ?? "").then(
            (tracks) => {
              if (tracks.length > 0) playTracks(tracks, 0);
              else if (artist.songs[0]) startMix(artist.songs[0]);
              else showToast("믹스를 불러올 수 없습니다");
            },
            () => {
              if (artist.songs[0]) startMix(artist.songs[0]);
              else showToast("믹스를 불러올 수 없습니다");
            },
          );
        } else if (artist.songs[0]) {
          startMix(artist.songs[0]);
        } else {
          showToast("믹스를 시작할 수 없습니다");
        }
      },
      () => showToast("아티스트를 불러올 수 없습니다"),
    );
  };

  return (
    <div ref={rootRef} popover="manual" className={`${topbar.menuAnchor} ${topbar.floating}`} {...menuPlaceProps(shown.place)}>
      <div
        key={floating.session}
        ref={panelRef}
        id={menuId}
        role="menu"
        aria-label={`${title} 메뉴`}
        className={`${topbar.morph} ${topbar.menu}`}
        hidden={!open}
        onKeyDown={menu.onMenuKeyDown}
        onContextMenu={(event) => event.preventDefault()}
      >
        <div className={topbar.menuViewport}>
          <div className={topbar.menuView}>
            <p className={`${topbar.menuTitle} ${topbar.reveal}`} style={revealOrder(0)} aria-hidden="true">
              <span className={topbar.menuTitleText}>
                <MarqueeText text={title} singleLine />
              </span>
            </p>
            <div className={`${topbar.menuItems} ${scrollFade.fade}`}>
              <button {...item(1, () => router.push(musicHref({ kind: "artist", id })))}>
                <UserIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>아티스트 페이지로 이동</span>
              </button>
              <button {...item(2, playTopSongs)}>
                <PlayIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>인기곡 재생</span>
              </button>
              <button {...item(3, startArtistMix)}>
                <MixIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>믹스 시작</span>
              </button>
              <button
                {...item(4, () => {
                  void copyText(musicShareUrl({ kind: "artist", id })).then((copied) =>
                    showToast(copied ? "링크가 복사되었습니다" : "복사에 실패했습니다"),
                  );
                })}
              >
                <LinkIcon className={topbar.itemIcon} />
                <span className={topbar.itemLabel}>공유</span>
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
});
