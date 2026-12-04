import { useEffect, useState } from "react";
import { BookmarkIcon, DiscIcon, LinkIcon, PinIcon, ThumbDownIcon, UserIcon } from "@/components/icons";
import { revealOrder } from "@/components/topbar/reveal";
import topbar from "@/components/topbar/TopBar.module.css";
import { useAccountStatus } from "@/lib/account";
import { api } from "@/lib/api";
import { copyText } from "@/lib/clipboard";
import { sendFeedback, setDisliked } from "@/lib/library";
import type { TrackMenuInfo } from "@/lib/music";
import { musicHref } from "@/lib/routes";
import type { Track } from "@/lib/song";
import { showToast } from "@/lib/toast";
import { musicWatchUrl } from "@/lib/youtube";
import { useRouter } from "@/router";

/**
 * 곡 메뉴를 열 때 YouTube Music이 그 곡의 메뉴에 싣는 것(앨범·아티스트, 싫어요, 보관함 저장·고정 상태)을 받는다.
 * 받는 중이거나 받지 못했으면(계정을 연결하지 않았다) null이고, 그동안 그것이 있어야 하는 항목은 꺼져 있다.
 * `session`은 메뉴를 열 때마다 달라지는 값이다. 계정에서 바뀌는 것이라 열 때마다 새로 받는다.
 */
/** 최근 조회한 곡 메뉴 정보(30초 TTL 캐시). 같은 곡 메뉴를 다시 열 때 즉시 표시된다. */
const MENU_CACHE_TTL_MS = 30_000;
const MAX_MENU_CACHE = 100;
const menuInfoCache = new Map<string, { info: TrackMenuInfo; expiresAt: number }>();
api.onAccountChange(() => menuInfoCache.clear());

function cacheMenuInfo(videoId: string, info: TrackMenuInfo): void {
  if (menuInfoCache.has(videoId)) menuInfoCache.delete(videoId);
  else if (menuInfoCache.size >= MAX_MENU_CACHE) {
    const oldest = menuInfoCache.keys().next().value;
    if (oldest !== undefined) menuInfoCache.delete(oldest);
  }
  menuInfoCache.set(videoId, { info, expiresAt: performance.now() + MENU_CACHE_TTL_MS });
}

function readCachedMenuInfo(videoId: string): TrackMenuInfo | null {
  const entry = menuInfoCache.get(videoId);
  if (!entry) return null;
  if (entry.expiresAt <= performance.now()) {
    menuInfoCache.delete(videoId);
    return null;
  }
  return entry.info;
}

export function useTrackMenuInfo(videoId: string | null, session: number, open: boolean): TrackMenuInfo | null {
  const [result, setResult] = useState<{ key: string; info: TrackMenuInfo } | null>(null);
  const key = `${videoId}:${session}`;

  useEffect(() => {
    if (!open || videoId === null) return;
    let stale = false;
    api.trackMenu(videoId).then(
      (info) => {
        cacheMenuInfo(videoId, info);
        if (!stale) setResult({ key, info });
      },
      // 받지 못하면 그 항목들이 꺼진 채로 남는다.
      () => {},
    );
    return () => {
      stale = true;
    };
  }, [videoId, key, open]);

  if (result?.key === key) return result.info;
  return videoId ? readCachedMenuInfo(videoId) : null;
}

type Props = {
  track: Track;
  info: TrackMenuInfo | null;
  /** 첫 항목이 나타나는 순번(.reveal의 --i). 나머지가 그 뒤를 잇는다. */
  order: number;
  /** 항목을 누른 뒤 부른다(메뉴를 닫는다). */
  onDone: () => void;
};

/** 할 수 없는 항목(받는 중, 앨범이 없는 곡)도 화살표로는 지나갈 수 있게 disabled 대신 aria-disabled로 둔다. */
function itemProps(order: number, disabled: boolean, run: () => void, onDone: () => void) {
  return {
    type: "button" as const,
    role: "menuitem",
    "aria-disabled": disabled,
    tabIndex: -1,
    className: `${topbar.item} ${topbar.reveal}`,
    style: revealOrder(order),
    onClick: () => {
      if (disabled) return;
      run();
      onDone();
    },
  };
}

/**
 * 곡 메뉴에서 계정에 적는 두 항목: 싫어요, 보관함에 저장. YouTube Music의 곡 메뉴와 같은 일을 한다.
 * 보관함 항목은 YouTube Music이 그 곡의 메뉴에 실어 줄 때만 켜진다(좋아요로 이미 보관함에 있는 곡에는 없다).
 */
export function TrackAccountItems({ track, info, order, onDone }: Props) {
  const connected = useAccountStatus()?.connected === true;
  const library = connected ? (info?.library ?? null) : null;
  const loading = connected && info === null;
  const disliked = connected && info?.disliked === true;
  return (
    <>
      <button
        {...itemProps(
          order,
          !connected || loading,
          () => {
            menuInfoCache.delete(track.videoId);
            void setDisliked(track, !disliked);
          },
          onDone,
        )}
        aria-busy={loading || undefined}
      >
        <ThumbDownIcon solid={disliked} className={topbar.itemIcon} />
        <span className={topbar.itemLabel}>{loading ? "불러오는 중…" : disliked ? "싫어요 취소" : "싫어요"}</span>
      </button>
      <button
        {...itemProps(
          order + 1,
          library === null,
          () => {
            menuInfoCache.delete(track.videoId);
            if (library) void sendFeedback(library.token, library.on ? "보관함에서 삭제되었습니다" : "보관함에 저장되었습니다");
          },
          onDone,
        )}
        aria-busy={loading || undefined}
      >
        <BookmarkIcon solid={library?.on} className={topbar.itemIcon} />
        <span className={topbar.itemLabel}>{library?.on ? "보관함에서 삭제" : "보관함에 저장"}</span>
      </button>
    </>
  );
}

/**
 * 곡 메뉴의 아래쪽 묶음: 앨범으로 이동, 아티스트 페이지로 이동, 공유, 다시 듣기에 고정. 곡 줄의 메뉴(TrackMenu)와
 * 재생 화면의 곡 메뉴(SongMenu)가 함께 쓴다. 곡을 어디에 넣는 위쪽 항목들과 하는 일이 달라 구분선으로 가른다.
 */
export function TrackGoItems({
  track,
  info,
  order,
  onDone,
  onNavigate,
  fallbackAlbumId,
  fallbackArtistId,
}: Props & { onNavigate?: () => void; fallbackAlbumId?: string | null; fallbackArtistId?: string | null }) {
  const router = useRouter();
  const connected = useAccountStatus()?.connected === true;
  const loading = info === null;
  const albumId = info?.albumId ?? fallbackAlbumId ?? null;
  const artistId = info?.artistId ?? fallbackArtistId ?? null;
  const pin = connected ? (info?.pin ?? null) : null;
  const go = (kind: "album" | "artist", id: string | null) =>
    itemProps(
      order + (kind === "album" ? 1 : 2),
      !id,
      () => {
        if (!id) return;
        onNavigate?.();
        router.push(musicHref({ kind, id }));
      },
      onDone,
    );

  return (
    <>
      <div role="separator" className={`${topbar.menuDivider} ${topbar.reveal}`} style={revealOrder(order)} />
      <button {...go("album", albumId)} aria-busy={(loading && !albumId) || undefined}>
        <DiscIcon className={topbar.itemIcon} />
        <span className={topbar.itemLabel}>앨범으로 이동</span>
      </button>
      <button {...go("artist", artistId)} aria-busy={(loading && !artistId) || undefined}>
        <UserIcon className={topbar.itemIcon} />
        <span className={topbar.itemLabel}>아티스트 페이지로 이동</span>
      </button>
      {/* 메뉴는 바로 닫히므로 알림이 없으면 복사됐는지 알 길이 없다. */}
      <button
        {...itemProps(
          order + 3,
          false,
          () => void copyText(musicWatchUrl(track.videoId)).then((copied) => showToast(copied ? "링크가 복사되었습니다" : "복사에 실패했습니다")),
          onDone,
        )}
      >
        <LinkIcon className={topbar.itemIcon} />
        <span className={topbar.itemLabel}>공유</span>
      </button>
      <button
        {...itemProps(
          order + 4,
          pin === null,
          () => {
            menuInfoCache.delete(track.videoId);
            if (pin) void sendFeedback(pin.token, pin.on ? "다시 듣기에서 고정이 해제되었습니다" : "다시 듣기에 고정되었습니다");
          },
          onDone,
        )}
      >
        <PinIcon className={topbar.itemIcon} />
        <span className={topbar.itemLabel}>{pin?.on ? "다시 듣기에서 고정 해제" : "다시 듣기에 고정"}</span>
      </button>
    </>
  );
}
