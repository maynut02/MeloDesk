import { useCallback, useState } from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import { BellIcon, MixIcon, RefreshIcon, ShuffleIcon } from "@/components/icons";
import { Cover } from "@/components/music/Cover";
import { Shelf } from "@/components/music/Shelf";
import { PageScroll } from "@/components/PageScroll";
import { Backdrop } from "@/components/player/Backdrop";
import { useNowPlaying } from "@/components/player/nowPlayingContext";
import { Section, SectionMore } from "@/components/Section";
import skeleton from "@/components/Skeleton.module.css";
import { SkeletonRows, useContentFade } from "@/components/tracks/SkeletonRows";
import { SongRows } from "@/components/tracks/SongRows";
import { api } from "@/lib/api";
import { setSubscribed } from "@/lib/library";
import type { MusicArtist } from "@/lib/music";
import { shuffled } from "@/lib/queue";
import { moreHref } from "@/lib/routes";
import { usePageTitle } from "@/lib/title";
import { showToast } from "@/lib/toast";
import { useLoaded } from "@/lib/useLoaded";
import page from "../page.module.css";
import styles from "./collection.module.css";

const loadArtist = (id: string) => api.artist(id);

/**
 * 아티스트 화면(/artist/채널ID): 이름과 믹스·셔플·구독 버튼, 구독자·월간 시청자 수, 인기곡, 묶음(앨범·싱글·비슷한 아티스트), 아티스트 소개.
 */
export function ArtistPage({ id }: { id: string }) {
  const artist = useLoaded(loadArtist, id);
  const contentFadeRef = useContentFade(artist.state === "loading", artist.state === "ready");
  usePageTitle(artist.state === "ready" && artist.value.name ? artist.value.name : "아티스트");
  return (
    <>
      <Backdrop />
      <PageScroll>
        <main className={page.main}>
          {artist.state === "loading" ? (
            <div aria-busy="true" aria-label="불러오는 중">
              <div className={styles.headerSkeleton} aria-hidden="true">
                <span className={`${skeleton.block} ${styles.coverSkeleton} ${styles.coverSkeletonRound}`} />
                <div className={styles.infoSkeleton}>
                  <span className={`${skeleton.block} ${styles.lineSkeleton} ${styles.titleSkeleton}`} />
                  <span className={`${skeleton.block} ${skeleton.subtle} ${styles.lineSkeleton} ${styles.metaSkeleton}`} />
                  <div className={styles.actionsSkeleton}>
                    <span className={`${skeleton.block} ${styles.actionPillPrimary}`} />
                    <span className={`${skeleton.block} ${skeleton.subtle} ${styles.actionPillMiddle}`} />
                    <span className={`${skeleton.block} ${skeleton.subtle} ${styles.actionPillEnd}`} />
                  </div>
                </div>
              </div>
              <SkeletonRows count={6} />
            </div>
          ) : artist.state === "failed" ? (
            <div className={page.errorBox}>
              <p className={page.message}>아티스트를 불러올 수 없습니다. 잠시 후 다시 시도해 주세요.</p>
              <button type="button" className={`${button.pill} ${button.quiet}`} onClick={artist.retry}>
                <RefreshIcon />
                다시 시도
              </button>
            </div>
          ) : (
            <div ref={contentFadeRef}>
              <Found key={artist.value.id} artist={artist.value} />
            </div>
          )}
        </main>
      </PageScroll>
    </>
  );
}

function Found({ artist }: { artist: MusicArtist }) {
  const { name, songs, songsMore, shelves, description, shuffleId, shuffleParams, radioId, radioParams } = artist;
  const stats = [artist.subscribers, artist.monthlyListeners].filter(Boolean).join("\u2002");
  const { playTracks, startMix } = useNowPlaying();
  const [subState, setSubState] = useState<{ base: MusicArtist; subscribed: boolean } | null>(null);
  const [subBusy, setSubBusy] = useState(false);
  const [busyAction, setBusyAction] = useState<"radio" | "shuffle" | null>(null);

  const subscribed = subState?.base === artist ? subState.subscribed : (artist.subscribed ?? null);
  const topSongsPlaylistId = songsMore?.kind === "playlist" ? songsMore.id : null;
  const canMix = Boolean(radioId) || songs.length > 0;
  const canShuffle = Boolean(shuffleId) || Boolean(topSongsPlaylistId) || songs.length >= 2;

  const toggleSubscribe = () => {
    if (subscribed === null || subBusy) return;
    const next = !subscribed;
    setSubBusy(true);
    setSubState({ base: artist, subscribed: next });
    void setSubscribed(artist.id, next)
      .then((done) => {
        if (!done) setSubState(null);
      })
      .finally(() => setSubBusy(false));
  };

  const startRadio = () => {
    if (!canMix || busyAction !== null) return;
    if (!radioId) {
      if (songs[0]) startMix(songs[0]);
      return;
    }
    setBusyAction("radio");
    void api
      .radio(radioId, radioParams ?? "")
      .then(
        (tracks) => {
          if (tracks.length > 0) playTracks(tracks, 0);
          else if (songs[0]) startMix(songs[0]);
          else showToast("아티스트 믹스를 불러올 수 없습니다");
        },
        () => {
          if (songs[0]) startMix(songs[0]);
          else showToast("아티스트 믹스를 불러올 수 없습니다");
        },
      )
      .finally(() => setBusyAction(null));
  };

  const startShuffle = () => {
    if (!canShuffle || busyAction !== null) return;
    const fallbackLocalShuffle = () => {
      if (songs.length > 0) playTracks(shuffled(songs), 0);
      else showToast("셔플 재생할 곡이 없습니다");
    };
    const shuffleTopSongsPlaylist = () => {
      if (!topSongsPlaylistId) {
        fallbackLocalShuffle();
        return Promise.resolve();
      }
      return api.playlist(topSongsPlaylistId).then(
        (collection) => {
          if (collection.tracks.length > 0) playTracks(shuffled(collection.tracks), 0);
          else fallbackLocalShuffle();
        },
        fallbackLocalShuffle,
      );
    };

    if (shuffleId) {
      setBusyAction("shuffle");
      void api
        .radio(shuffleId, shuffleParams ?? "")
        .then(
          (tracks) => {
            if (tracks.length > 0) {
              playTracks(tracks, 0);
              return;
            }
            return shuffleTopSongsPlaylist();
          },
          () => shuffleTopSongsPlaylist(),
        )
        .finally(() => setBusyAction(null));
      return;
    }

    if (topSongsPlaylistId) {
      setBusyAction("shuffle");
      void shuffleTopSongsPlaylist().finally(() => setBusyAction(null));
      return;
    }

    fallbackLocalShuffle();
  };

  const playTopSong = useCallback(
    (index: number) => {
      if (topSongsPlaylistId) {
        playTracks(songs, index, () => api.playlist(topSongsPlaylistId).then((collection) => collection.tracks));
        return;
      }
      playTracks(songs, index);
    },
    [playTracks, songs, topSongsPlaylistId],
  );

  return (
    <>
      <header className={styles.header}>
        <Cover src={artist.thumbnail} round className={styles.cover} />
        <div className={styles.info}>
          <h1 className={styles.name}>{name}</h1>
          {stats ? <p className={styles.summary}>{stats}</p> : null}
          <div className={styles.actions}>
            <div className={group.group}>
              <button
                type="button"
                className={`${button.pill} ${button.primary}`}
                disabled={!canMix || busyAction !== null}
                onClick={startRadio}
              >
                <MixIcon />
                믹스
              </button>
              <button
                type="button"
                className={button.pill}
                disabled={!canShuffle || busyAction !== null}
                data-tooltip=""
                onClick={startShuffle}
              >
                <ShuffleIcon />
                <span className={styles.label}>셔플</span>
              </button>
              {subscribed !== null ? (
                <button
                  type="button"
                  className={button.pill}
                  aria-pressed={subscribed}
                  disabled={subBusy}
                  data-tooltip=""
                  onClick={toggleSubscribe}
                >
                  <BellIcon solid={subscribed} />
                  <span className={styles.label}>{subscribed ? "구독 중" : "구독"}</span>
                </button>
              ) : null}
            </div>
          </div>
        </div>
      </header>
      {songs.length > 0 ? (
        <Section title="인기곡" action={songsMore ? <SectionMore title="인기곡" href={moreHref(songsMore)} /> : undefined}>
          <SongRows tracks={songs} label={`${name}의 인기곡`} onPlay={playTopSong} />
        </Section>
      ) : null}
      {shelves.map((shelf, index) => (
        <Shelf key={`${index}:${shelf.title}`} title={shelf.title} cards={shelf.cards} more={shelf.more} />
      ))}
      {description ? <ArtistAbout description={description} /> : null}
      {songs.length === 0 && shelves.length === 0 ? <p className={page.message}>표시할 음악이 없습니다.</p> : null}
    </>
  );
}

function ArtistAbout({ description }: { description: string }) {
  const [expanded, setExpanded] = useState(false);
  return (
    <Section title="소개">
      <div className={styles.aboutBox}>
        <p className={expanded ? styles.aboutText : `${styles.aboutText} ${styles.aboutClamped}`}>
          {description}
        </p>
        {description.length > 140 ? (
          <button
            type="button"
            className={styles.aboutToggle}
            onClick={() => setExpanded((v) => !v)}
          >
            {expanded ? "접기" : "더 보기"}
          </button>
        ) : null}
      </div>
    </Section>
  );
}
