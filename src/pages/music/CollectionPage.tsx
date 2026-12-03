import { Fragment, memo, useCallback, useEffect, useId, useMemo, useRef, useState, type CSSProperties } from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import {
  BookmarkIcon,
  CheckIcon,
  MixIcon,
  PencilIcon,
  PlayIcon,
  PlusIcon,
  RefreshIcon,
  ShuffleIcon,
  TrashIcon,
} from "@/components/icons";
import { Cover } from "@/components/music/Cover";
import { PageScroll } from "@/components/PageScroll";
import pillLink from "@/components/PillLink.module.css";
import { Backdrop } from "@/components/player/Backdrop";
import { useNowPlaying, useQueue } from "@/components/player/nowPlayingContext";
import scrollFade from "@/components/ScrollFade.module.css";
import skeleton from "@/components/Skeleton.module.css";
import { PANEL_PAD_REM, type MenuOrigin } from "@/components/topbar/floatingPlace";
import { useMorphDuration } from "@/components/topbar/morphDuration";
import { revealOrder } from "@/components/topbar/reveal";
import topbar from "@/components/topbar/TopBar.module.css";
import { useFloating } from "@/components/topbar/useFloating";
import { useMenu } from "@/components/topbar/useMenu";
import { SkeletonRows, useContentFade } from "@/components/tracks/SkeletonRows";
import { TrackList } from "@/components/tracks/TrackList";
import { TrackMenu, type TrackMenuHandle } from "@/components/tracks/TrackMenu";
import controls from "@/components/tracks/controls.module.css";
import { api } from "@/lib/api";
import {
  deletePlaylist,
  movePlaylistTrack,
  setSaved,
  updatePlaylist,
  useAccountEpoch,
  useLibraryRevision,
} from "@/lib/library";
import {
  LIKED_PLAYLIST_ID,
  MAX_PLAYLIST_DESCRIPTION_LENGTH,
  MAX_PLAYLIST_NAME_LENGTH,
  PLAYLIST_PRIVACY_OPTIONS,
  type MusicCollection,
  type PlaylistPrivacy,
} from "@/lib/music";
import { moved, shuffled } from "@/lib/queue";
import { LIBRARY_HREF, musicHref } from "@/lib/routes";
import { tracksSummary, type Track } from "@/lib/song";
import { usePageTitle } from "@/lib/title";
import { showToast } from "@/lib/toast";
import { useLoaded } from "@/lib/useLoaded";
import { Link, useRouter } from "@/router";
import page from "../page.module.css";
import styles from "./collection.module.css";

type Props = { kind: MusicCollection["kind"]; id: string };

const KIND_NAMES: Record<MusicCollection["kind"], string> = { album: "앨범", playlist: "플레이리스트" };
const UNAVAILABLE: Record<MusicCollection["kind"], string> = {
  album: "앨범을 불러올 수 없습니다. 삭제되었거나 볼 수 없는 앨범일 수 있습니다.",
  playlist: "플레이리스트를 불러올 수 없습니다. 삭제되었거나 볼 수 없는 플레이리스트일 수 있습니다.",
};
const PRIVACY_LABELS: Record<PlaylistPrivacy, string> = {
  private: "비공개",
  unlisted: "일부 공개",
  public: "공개",
};

/** YouTube Music 공식 차트(한국 인기곡 Top100 등)인지 판별해 순위 번호·변동을 표시한다. */
function isChartCollection(collection: MusicCollection): boolean {
  if (collection.kind !== "playlist" || collection.editable) return false;
  return (
    collection.tracks.some((track) => track.rank !== undefined) ||
    /(?:^|·\s*)(?:차트|charts?)(?:\s|$|·)/i.test(collection.subtitle.trim()) ||
    /\btop\s*\d+\b/i.test(collection.title)
  );
}

const loadAlbum = (id: string) => api.album(id);
const loadPlaylist = (id: string) => api.playlist(id);

/** 앨범(/album/ID)이나 플레이리스트(/playlist/ID) 하나의 화면. 창 제목은 받은 이름으로 건다. */
export function CollectionPage({ kind, id }: Props) {
  const account = useAccountEpoch();
  return (
    <>
      <Backdrop />
      <PageScroll>
        <main className={page.main}>
          <CollectionView key={account} kind={kind} id={id} />
        </main>
      </PageScroll>
    </>
  );
}

function CollectionView({ kind, id }: Props) {
  const revision = useLibraryRevision();
  const loaded = useLoaded(kind === "album" ? loadAlbum : loadPlaylist, id, revision);
  const [deleted, setDeleted] = useState(false);
  useEffect(() => () => setDeleted(false), []);
  const contentFadeRef = useContentFade(loaded.state === "loading", loaded.state === "ready" && !deleted);

  usePageTitle(loaded.state === "ready" && loaded.value.title ? loaded.value.title : KIND_NAMES[kind]);

  if (deleted) return null;
  if (loaded.state === "loading") {
    return (
      <div aria-busy="true" aria-label="불러오는 중">
        <div className={styles.headerSkeleton} aria-hidden="true">
          <span className={`${skeleton.block} ${styles.coverSkeleton}`} />
          <div className={styles.infoSkeleton}>
            <span className={`${skeleton.block} ${styles.lineSkeleton} ${styles.titleSkeleton}`} />
            <span className={`${skeleton.block} ${skeleton.subtle} ${styles.lineSkeleton} ${styles.metaSkeleton}`} />
            <span className={`${skeleton.block} ${skeleton.subtle} ${styles.lineSkeleton} ${styles.metaSkeletonShort}`} />
            <div className={styles.actionsSkeleton}>
              <span className={`${skeleton.block} ${styles.actionPillPrimary}`} />
              <span className={`${skeleton.block} ${skeleton.subtle} ${styles.actionPillMiddle}`} />
              <span className={`${skeleton.block} ${skeleton.subtle} ${styles.actionPillEnd}`} />
            </div>
          </div>
        </div>
        <SkeletonRows count={6} />
      </div>
    );
  }
  if (loaded.state === "failed") {
    return (
      <div className={page.errorBox}>
        <p className={page.message}>
          {UNAVAILABLE[kind]}{" "}
          <Link href={LIBRARY_HREF} className={pillLink.link}>
            보관함
          </Link>
        </p>
        <button type="button" className={`${button.pill} ${button.quiet}`} onClick={loaded.retry}>
          <RefreshIcon />
          다시 시도
        </button>
      </div>
    );
  }
  return (
    <div ref={contentFadeRef}>
      <Found collection={loaded.value} onDelete={() => setDeleted(true)} />
    </div>
  );
}

function Found({ collection, onDelete }: { collection: MusicCollection; onDelete: () => void }) {
  const { id, title, editable, description, privacy, radioId, radioParams } = collection;
  const liked = collection.kind === "playlist" && id === LIKED_PLAYLIST_ID;
  const router = useRouter();
  const { playTracks } = useNowPlaying();
  const [reordered, setReordered] = useState<{ base: readonly Track[]; tracks: readonly Track[] } | null>(null);
  const tracks = reordered?.base === collection.tracks ? reordered.tracks : collection.tracks;
  const [saving, setSaving] = useState<{ base: MusicCollection; saved: boolean } | null>(null);
  const saved = saving?.base === collection ? saving.saved : collection.saved;
  const [radioBusy, setRadioBusy] = useState(false);
  const menuRef = useRef<TrackMenuHandle>(null);
  const empty = tracks.length === 0;
  const ranked = useMemo(() => isChartCollection(collection), [collection]);
  const summary = useMemo(() => tracksSummary(tracks), [tracks]);

  const move = useCallback(
    (from: number, to: number) => {
      const track = tracks[from];
      if (!track || from === to || !tracks[to]) return;
      const next = moved(tracks, from, to);
      setReordered({ base: collection.tracks, tracks: next });
      const target = to === 0 ? { before: next[1].videoId } : { after: next[to - 1].videoId };
      void movePlaylistTrack(id, track.videoId, target).then((done) => {
        if (!done) setReordered(null);
      });
    },
    [collection.tracks, id, tracks],
  );

  const handlePlay = useCallback((index: number) => playTracks(tracks, index), [playTracks, tracks]);
  const handleMenu = useCallback((track: Track, origin: MenuOrigin) => menuRef.current?.open(track, origin), []);

  const startRadio = () => {
    if (!radioId || radioBusy) return;
    setRadioBusy(true);
    void api
      .radio(radioId, radioParams ?? "")
      .then(
        (radioTracks) => {
          if (radioTracks.length > 0) playTracks(radioTracks, 0);
          else showToast("믹스를 불러올 수 없습니다");
        },
        () => showToast("믹스를 불러올 수 없습니다"),
      )
      .finally(() => setRadioBusy(false));
  };

  return (
    <>
      <header className={styles.header}>
        <Cover src={collection.thumbnail} className={styles.cover} />
        <div className={styles.info}>
          <div className={styles.nameRow}>
            <h1 className={styles.name}>{title}</h1>
            {editable && privacy ? <span className={styles.privacyBadge}>{PRIVACY_LABELS[privacy]}</span> : null}
            {editable ? (
              <EditPlaylist
                id={id}
                title={title}
                description={description}
                privacy={privacy ?? "private"}
              />
            ) : null}
          </div>
          <About collection={collection} />
          <p className={styles.summary}>{summary}</p>
          {description ? <p className={styles.descriptionInline}>{description}</p> : null}
          <div className={styles.actions}>
            <div className={group.group}>
              <button
                type="button"
                className={`${button.pill} ${button.primary}`}
                disabled={empty}
                onClick={() => playTracks(tracks, 0)}
              >
                <PlayIcon />
                재생
              </button>
              <button
                type="button"
                className={button.pill}
                aria-disabled={tracks.length < 2 || undefined}
                data-tooltip=""
                onClick={() => {
                  if (tracks.length < 2) return;
                  playTracks(shuffled(tracks), 0);
                }}
              >
                <ShuffleIcon />
                <span className={styles.label}>셔플 재생</span>
              </button>
              {radioId ? (
                <button
                  type="button"
                  className={button.pill}
                  disabled={radioBusy}
                  data-tooltip=""
                  onClick={startRadio}
                >
                  <MixIcon />
                  <span className={styles.label}>믹스</span>
                </button>
              ) : null}
              <QueueAllButton tracks={tracks} />
              {saved === null ? null : (
                <button
                  type="button"
                  className={button.pill}
                  aria-pressed={saved}
                  data-tooltip=""
                  onClick={() => {
                    setSaving({ base: collection, saved: !saved });
                    void setSaved(collection.kind, id, !saved).then((done) => {
                      if (!done) setSaving(null);
                    });
                  }}
                >
                  <BookmarkIcon solid={saved} />
                  <span className={styles.label}>{saved ? "보관함에서 삭제" : "보관함에 저장"}</span>
                </button>
              )}
              {editable ? (
                <DeletePlaylist
                  onConfirm={() => {
                    void deletePlaylist(id).then((done) => {
                      if (!done) return;
                      onDelete();
                      router.replace(LIBRARY_HREF);
                    });
                  }}
                />
              ) : null}
            </div>
          </div>
        </div>
      </header>
      {empty ? (
        <p className={page.message}>
          {liked
            ? "좋아요 표시한 곡이 없습니다. 재생 화면의 하트 버튼이나 곡의 더보기(…) 메뉴에서 표시할 수 있습니다."
            : editable
              ? "담긴 곡이 없습니다. 곡의 더보기(…) 메뉴의 ‘플레이리스트에 담기’로 추가할 수 있습니다."
              : "재생할 수 있는 곡이 없습니다."}
        </p>
      ) : (
        <TrackList
          tracks={tracks}
          label={`${title}의 곡`}
          numbered={ranked}
          onPlay={handlePlay}
          onMove={editable ? move : undefined}
          onMenu={handleMenu}
        />
      )}
      <TrackMenu ref={menuRef} fromPlaylistId={editable ? id : undefined} />
    </>
  );
}

const About = memo(function About({ collection }: { collection: MusicCollection }) {
  const { artist, artistRuns, subtitle } = collection;
  if (!artist && !subtitle) return null;
  return (
    <p className={styles.summary}>
      {artistRuns.length > 0
        ? artistRuns.map((run, index) =>
            run.id ? (
              <Link key={index} href={musicHref({ kind: "artist", id: run.id })} className={pillLink.link}>
                {run.text}
              </Link>
            ) : (
              <Fragment key={index}>{run.text}</Fragment>
            ),
          )
        : artist}
      {artist && subtitle ? " · " : null}
      {subtitle}
    </p>
  );
});

const QueueAllButton = memo(function QueueAllButton({ tracks }: { tracks: readonly Track[] }) {
  const { queueLast } = useNowPlaying();
  const queue = useQueue();
  const empty = tracks.length === 0;
  const allQueued = useMemo(() => {
    if (tracks.length === 0) return true;
    if (queue.tracks.length === 0) return false;
    const queued = new Set<string>();
    for (const track of queue.tracks) queued.add(track.videoId);
    for (const track of tracks) {
      if (!queued.has(track.videoId)) return false;
    }
    return true;
  }, [queue.tracks, tracks]);
  const disabled = empty || allQueued;
  return (
    <button
      type="button"
      className={button.pill}
      aria-disabled={disabled || undefined}
      data-tooltip=""
      onClick={() => {
        if (disabled) return;
        queueLast(tracks);
      }}
    >
      {allQueued && !empty ? <CheckIcon /> : <PlusIcon />}
      <span className={styles.label}>{allQueued && !empty ? "현재 재생목록에 추가됨" : "현재 재생목록에 추가"}</span>
    </button>
  );
});

type EditPlace = {
  left: number;
  top: number;
  size: number;
  alignStart: boolean;
};

function EditPlaylist({
  id,
  title,
  description,
  privacy,
}: {
  id: string;
  title: string;
  description: string;
  privacy: PlaylistPrivacy;
}) {
  const menu = useMenu("input");
  const { open, setOpen, rootRef, buttonRef, menuId } = menu;
  const floating = useFloating(menu, true);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<EditPlace | null>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef, floatingRef: rootRef, session: floating.session });

  const openEditor = () => {
    if (open) {
      setOpen(false);
      return;
    }
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
    const panelWidth = Math.min(21 * rem, window.innerWidth - 2 * rem);
    const pad = PANEL_PAD_REM * rem;
    const rect = trigger.getBoundingClientRect();
    const size = trigger.offsetWidth;
    const left = rect.left + (rect.width - size) / 2;
    const top = rect.top + (rect.height - size) / 2;
    const mainRect = trigger.closest("main")?.getBoundingClientRect();
    const leftBound = mainRect?.left ?? 8;
    const rightBound = mainRect?.right ?? window.innerWidth;
    const fitsRight = left - pad + panelWidth <= rightBound - 8;
    const alignStart = fitsRight || rightBound - left >= left + size - leftBound;
    setPlace({ left, top, size, alignStart });
    floating.show(trigger, trigger);
  };

  const close = () => setOpen(false);

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={`${button.icon} ${button.muted} ${styles.rename}`}
        aria-label="플레이리스트 정보 수정"
        data-tooltip=""
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={menuId}
        onClick={openEditor}
      >
        <PencilIcon />
      </button>
      {/* 최상위 층(popover)에 띄워 PageScroll의 mask-image 바깥에서 배경 블러(backdrop-filter)가 그대로 살아 있게 한다. */}
      <div
        ref={rootRef}
        popover="manual"
        className={`${topbar.menuAnchor} ${topbar.floating} ${styles.editAnchor}`}
        style={
          place
            ? ({
                left: place.left,
                top: place.top,
                "--trigger": `${place.size}px`,
                "--menu-width": "21rem",
              } as CSSProperties)
            : undefined
        }
      >
        {place ? (
          <>
            <button
              type="button"
              className={topbar.floatingClose}
              aria-label="닫기"
              tabIndex={-1}
              hidden={!open}
              onClick={close}
            >
              <PencilIcon />
            </button>
            <div
              key={floating.session}
              ref={panelRef}
              id={menuId}
              role="dialog"
              aria-label="플레이리스트 정보 수정"
              data-align={place.alignStart ? "start" : undefined}
              className={`${topbar.morph} ${topbar.menu} ${styles.editPanel}`}
              hidden={!open}
            >
              <p
                className={`${topbar.menuTitle} ${styles.editTitle} ${topbar.reveal}`}
                style={revealOrder(0)}
                aria-hidden="true"
              >
                플레이리스트 수정
              </p>
              <div className={`${topbar.menuBox} ${topbar.reveal}`} style={revealOrder(1)}>
                <EditPlaylistForm
                  title={title}
                  description={description}
                  privacy={privacy}
                  onCancel={close}
                  onSave={(patch) => {
                    void updatePlaylist(id, patch);
                    close();
                  }}
                />
              </div>
            </div>
          </>
        ) : null}
      </div>
    </>
  );
}

function EditPlaylistForm({
  title,
  description,
  privacy,
  onCancel,
  onSave,
}: {
  title: string;
  description: string;
  privacy: PlaylistPrivacy;
  onCancel: () => void;
  onSave: (patch: { name?: string; description?: string; privacy?: PlaylistPrivacy }) => void;
}) {
  const [name, setName] = useState(title);
  const [desc, setDesc] = useState(description);
  const [nextPrivacy, setNextPrivacy] = useState<PlaylistPrivacy>(privacy);

  return (
    <form
      className={styles.editForm}
      onSubmit={(event) => {
        event.preventDefault();
        onSave({
          name: name !== title ? name : undefined,
          description: desc !== description ? desc : undefined,
          privacy: nextPrivacy !== privacy ? nextPrivacy : undefined,
        });
      }}
    >
      <input
        className={controls.input}
        value={name}
        maxLength={MAX_PLAYLIST_NAME_LENGTH}
        placeholder="플레이리스트 이름"
        aria-label="플레이리스트 이름"
        autoComplete="off"
        onChange={(event) => setName(event.target.value)}
        onFocus={(event) => event.currentTarget.select()}
      />
      <div className={styles.editTextareaBox}>
        <textarea
          className={`${styles.editTextarea} ${scrollFade.fade}`}
          value={desc}
          rows={3}
          maxLength={MAX_PLAYLIST_DESCRIPTION_LENGTH}
          placeholder="설명 추가 (선택)"
          aria-label="플레이리스트 설명"
          onChange={(event) => setDesc(event.target.value)}
        />
      </div>
      <div className={controls.privacyRow} role="radiogroup" aria-label="공개 범위">
        {PLAYLIST_PRIVACY_OPTIONS.map((opt) => (
          <button
            key={opt.value}
            type="button"
            role="radio"
            aria-checked={nextPrivacy === opt.value}
            className={
              nextPrivacy === opt.value
                ? `${controls.privacyOption} ${controls.privacyActive}`
                : controls.privacyOption
            }
            onClick={() => setNextPrivacy(opt.value)}
          >
            {opt.label}
          </button>
        ))}
      </div>
      <div className={`${group.group} ${styles.editActions}`}>
        <button type="button" className={button.pill} onClick={onCancel}>
          취소
        </button>
        <button type="submit" className={`${button.pill} ${button.primary}`}>
          저장
        </button>
      </div>
    </form>
  );
}

function DeletePlaylist({ onConfirm }: { onConfirm: () => void }) {
  const menu = useMenu('[role="alertdialog"] button');
  const { open, setOpen, rootRef, buttonRef, menuId } = menu;
  const floating = useFloating(menu, true);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<EditPlace | null>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef, floatingRef: rootRef, session: floating.session });
  const textId = useId();

  const toggleConfirm = () => {
    if (open) {
      setOpen(false);
      return;
    }
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
    const panelWidth = Math.min(16 * rem, window.innerWidth - 2 * rem);
    const pad = PANEL_PAD_REM * rem;
    const rect = trigger.getBoundingClientRect();
    const size = trigger.offsetHeight;
    const top = rect.top + (rect.height - size) / 2;
    const mainRect = trigger.closest("main")?.getBoundingClientRect();
    const leftBound = mainRect?.left ?? 8;
    const rightBound = mainRect?.right ?? window.innerWidth;
    const fitsLeft = rect.right + pad - panelWidth >= leftBound + 8;
    const alignStart = !fitsLeft && rightBound - rect.left >= rect.right - leftBound;
    const left = alignStart ? rect.left : rect.right - size;
    setPlace({ left, top, size, alignStart });
    floating.show(trigger, trigger);
  };

  const close = () => setOpen(false);

  return (
    <div className={styles.deleteAnchor}>
      <button
        ref={triggerRef}
        type="button"
        className={`${button.pill} ${button.danger}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={menuId}
        data-tooltip=""
        onClick={toggleConfirm}
      >
        <TrashIcon />
        <span className={styles.label}>삭제</span>
      </button>
      {/* 최상위 층(popover)에 띄워 PageScroll의 mask-image 바깥에서 배경 블러(backdrop-filter)가 그대로 살아 있게 한다. */}
      <div
        ref={rootRef}
        popover="manual"
        className={`${topbar.menuAnchor} ${topbar.floating} ${styles.deleteFloating}`}
        style={
          place
            ? ({
                left: place.left,
                top: place.top,
                "--trigger": `${place.size}px`,
                "--menu-width": "16rem",
              } as CSSProperties)
            : undefined
        }
      >
        {place ? (
          <>
            <button
              type="button"
              className={`${topbar.floatingClose} ${styles.deleteClose}`}
              aria-label="닫기"
              tabIndex={-1}
              hidden={!open}
              onClick={close}
            >
              <TrashIcon />
            </button>
            <div
              key={floating.session}
              ref={panelRef}
              id={menuId}
              role="alertdialog"
              aria-label="플레이리스트 삭제"
              aria-describedby={textId}
              data-align={place.alignStart ? "start" : undefined}
              className={`${topbar.morph} ${topbar.menu} ${styles.deletePanel}`}
              hidden={!open}
            >
              <p
                className={`${topbar.menuTitle} ${styles.deleteTitle} ${topbar.reveal}`}
                style={revealOrder(0)}
                aria-hidden="true"
              >
                플레이리스트 삭제
              </p>
              <div className={`${topbar.menuBox} ${topbar.menuConfirm} ${topbar.reveal}`} style={revealOrder(1)}>
                <p id={textId}>
                  YouTube Music 계정에서 삭제됩니다. 복구할 수 없습니다.
                </p>
                <div className={group.group}>
                  <button
                    type="button"
                    className={button.pill}
                    onClick={() => {
                      close();
                      triggerRef.current?.focus();
                    }}
                  >
                    취소
                  </button>
                  <button
                    type="button"
                    className={`${button.pill} ${button.danger}`}
                    onClick={() => {
                      close();
                      onConfirm();
                    }}
                  >
                    삭제
                  </button>
                </div>
              </div>
            </div>
          </>
        ) : null}
      </div>
    </div>
  );
}
