import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { checkpoint, finishPlaybackRestore, livePlayback, publishMiniQueue, takeMiniSound } from "@/lib/backgroundPlayback";
import { api } from "@/lib/api";
import { useQueueLoads } from "./useQueueLoads";
import { loadCollection } from "@/lib/library";
import { ensureSortedLines } from "@/lib/lyrics";
import { readPlaybackSong } from "@/lib/lyricsPresence";
import {
  askFor,
  EMPTY_QUEUE,
  queueEntries,
  switchesOccurrence,
  readStoredQueue,
  selectNextCrossfadeVideoId,
  shuffled,
  type QueueContinuation,
  uniqueTracks,
  UP_NEXT_TRACKS,
  upcomingOf,
  withAppended,
  withNext,
  withOnlyCurrent,
  withSelected,
  withTrackInfo,
  withMoreSuggested,
  withSuggested,
  withUpcoming,
  type Queue,
  type RepeatMode,
} from "@/lib/queue";
import { playHref, playVideoId } from "@/lib/routes";
import { getAirPlayLatencyMs, getAudioQuality, getCrossfadeSeconds, getEqBands, getNormalize, useUpNext } from "@/lib/settings";
import { playPageTitle, type LyricLine, type Song, type Track } from "@/lib/song";
import { useCoverTitle } from "@/lib/title";
import { showToast } from "@/lib/toast";
import { setAddress, usePathname, useRouter } from "@/router";
import { NowPlayingSheet } from "./NowPlayingSheet";
import { clearCrossfadedTrack, markCrossfadedTrack } from "./usePlayer";
import {
  CoveredContext,
  NowPlayingContext,
  QueueContext,
  useCovered,
  type NowPlayingApi,
  type QueueState,
  type SongPreview,
} from "./nowPlayingContext";

/** 패널을 펼치며 직접 넣은 기록 항목 표시. 이 항목 바로 앞은 늘 패널 아래에 깔린 페이지다. */
const PANEL_ENTRY = "nowPlayingPanel";

const NEXT_REPEAT: Record<RepeatMode, RepeatMode> = { off: "all", all: "one", one: "off" };
/** 목록을 고친 뒤 이만큼 더 고치지 않으면 그때의 마지막 곡으로 자동 재생 곡을 묻는다(ms). 잇달아 고치는 동안 거듭 묻지 않는다. */
const SUGGEST_DELAY_MS = 300;
const NO_TRACKS: readonly Track[] = [];

function isPanelEntry(state: unknown): boolean {
  return typeof state === "object" && state !== null && PANEL_ENTRY in state;
}

/** 제목을 아직 모르는 곡의 줄. 곡 데이터를 받으면 제목·아티스트로 바뀐다. 그때까지는 영상 ID를 보인다. */
function unknownTrack(videoId: string): Track {
  return { videoId, title: videoId, artist: "", durationSec: null };
}

/** 곡 줄에 있던 정보로 목록의 줄을 만든다. 정보가 없으면 제목을 모르는 줄이다. */
function trackOf(videoId: string, preview?: SongPreview): Track {
  return preview
    ? { videoId, title: preview.title, artist: preview.artist, durationSec: preview.durationSec ?? null, artTrack: preview.artTrack ?? undefined }
    : unknownTrack(videoId);
}

/** 곡 데이터를 받기 전에 줄에 있는 정보만으로 띄우는 곡. 가사 등은 받는 대로 붙는다. 줄이 자동 생성 음원 여부를 모르면 null로 둔다. */
function previewSong(videoId: string, preview: SongPreview): Song {
  return { videoId, title: preview.title, artist: preview.artist, artists: [], artTrack: preview.artTrack ?? null, lines: [], lyricsVersion: null, lyricsSynced: true };
}

/** 받은 곡 가운데 목록에 없는 것을 앞에서부터 UP_NEXT_TRACKS곡까지 */
function freshTracks(queue: Queue, tracks: readonly Track[]): Track[] {
  const queued = new Set(queue.tracks.map((track) => track.videoId));
  return uniqueTracks(tracks.filter((track) => !queued.has(track.videoId))).slice(0, UP_NEXT_TRACKS);
}

/**
 * 지금 재생 중인 곡과 플레이어 상태를 페이지 밖(App)에 둔다. 페이지를 옮겨도 사라지지 않아 재생이 끊기지 않는다.
 * 페이지는 다른 곳으로 가면 숨겨지며(router의 Activity) effect가 정리되므로, 플레이어를 페이지 안에 두면 소리가 멈춘다.
 *
 * 패널은 주소 /play/영상ID에 있는 동안 펼쳐진다. 페이지가 아니라 지금 페이지 위에 덮이는 층이다.
 * - 펼치기: 페이지를 바꾸지 않고 기록에 /play/영상ID 항목만 더한다(router의 setAddress). 아래 페이지는 그대로 남아,
 *   끌어내리면 그 페이지가 보이고 위쪽 검색칸도 그 페이지의 검색어를 그대로 보인다.
 * - 접기: 그 항목에서 뒤로 간다. 뒤로 가기(마우스 옆 버튼, Alt+←)도 같다. 펼치고 접기를 되풀이해도 기록이 늘지 않는다.
 * - 펼친 채로 화면을 다시 불러와도 기록 항목에 아래 페이지가 적혀 있어(router) 그 페이지가 그대로 깔린다.
 *   재생 화면 주소에서 바로 열렸으면 재생 화면 페이지(PlayPage)가 아래에 깔리고, 접으면 그 항목을 첫 화면으로 바꾼다.
 *
 * 현재 재생목록(lib/queue)도 여기에 둔다. 지금 곡은 늘 목록 안에 있고, 곡이 끝나면 목록의 다음 곡으로 넘어간다.
 * 목록은 이 기기에 저장해 두었다가(localStorage) 다음에 열 때 되살린다. 앱을 껐다 켜도 남는다.
 * - 재생 화면이 아닌 곳에서 열리면(앱을 켰을 때): 듣던 곡을 미니 플레이어로 띄워만 둔다(재생은 누를 때 시작한다).
 * - 재생 화면(/play/영상ID)에서 열리면: 그 곡을 듣던 목록의 지금 곡으로 삼는다(목록에 없으면 지금 곡 다음에 끼운다).
 */
type InitialBoot = {
  playId: string | null;
  liveRepeat?: RepeatMode;
  pending?: QueueContinuation[];
  queue: Queue;
  song: Song | null;
  autoplay: boolean;
  wantedId: string | null;
  shownId: string | null;
  needsFetchId: string | null;
};

/**
 * 첫 렌더 전에 localStorage 재생목록과 현재 주소를 동기적으로 읽어 초기 상태를 만든다.
 * QueueDock이 첫 페인트 이후 1프레임 늦게 나타나 페이지를 336px 미는 CLS를 방지한다.
 */
function computeInitialBoot(): InitialBoot {
  const playId = playVideoId(window.location.pathname);
  const resume = livePlayback();
  if (resume) {
    const { queue, repeat } = resume.plan;
    const current = queue.tracks[queue.index];
    return {
      playId,
      queue,
      liveRepeat: repeat,
      song: previewSong(current.videoId, current),
      autoplay: false,
      wantedId: current.videoId,
      shownId: current.videoId,
      needsFetchId: current.videoId,
    };
  }
  const stored = readStoredQueue();

  if (playId !== null) {
    const nextQueue = withSelected(stored ?? EMPTY_QUEUE, unknownTrack(playId));
    const selected = nextQueue.tracks[nextQueue.index];
    const initialSong =
      selected && selected.title !== selected.videoId ? previewSong(selected.videoId, selected) : null;
    return {
      playId,
      queue: nextQueue,
      pending: stored?.pending,
      song: initialSong,
      autoplay: true,
      wantedId: playId,
      shownId: initialSong?.videoId ?? null,
      needsFetchId: playId,
    };
  }

  const track = stored?.tracks[stored.index];
  if (stored && track) {
    const initialSong = track.title !== track.videoId ? previewSong(track.videoId, track) : null;
    return {
      playId: null,
      queue: stored,
      pending: stored.pending,
      song: initialSong,
      autoplay: false,
      wantedId: track.videoId,
      shownId: initialSong?.videoId ?? null,
      needsFetchId: track.videoId,
    };
  }

  return {
    playId: null,
    queue: EMPTY_QUEUE,
    song: null,
    autoplay: true,
    wantedId: null,
    shownId: null,
    needsFetchId: null,
  };
}

export function NowPlayingProvider({ children }: { children: ReactNode }) {
  const router = useRouter();
  const upNext = useUpNext();
  const [boot] = useState(computeInitialBoot);
  const [song, setSong] = useState<Song | null>(boot.song);
  /** 주소가 재생 화면(/play/영상ID)인지. 곡이 있을 때만 패널이 덮는다(없는 영상의 404 화면은 덮지 않는다). */
  const [onPlayPath, setOnPlayPath] = useState(boot.playId !== null);
  const [queue, setQueue] = useState<Queue>(boot.queue);
  const [repeat, setRepeat] = useState<RepeatMode>(boot.liveRepeat ?? "off");
  /**
   * 플레이어를 만들자마자 재생할지. 되살린 목록을 미니 플레이어로 띄워 둘 때만 끈다(앱을 켠 것만으로 소리가 나지 않게).
   * 곡을 고르면 다시 켠다. 플레이어를 아직 만들기 전에 고른 곡도 바로 재생되게 하려는 것이다.
   */
  const [autoplay, setAutoplay] = useState(boot.autoplay);
  /** 동작(play, skip 등)이 읽는 지금 값. 동작은 다시 만들지 않으므로 state 대신 여기서 읽는다. */
  const queueRef = useRef<Queue>(boot.queue);
  const repeatRef = useRef<RepeatMode>(repeat);
  /** 지금 곡을 다시 틀어 달라고 한 횟수. 플레이어는 영상 ID가 바뀔 때만 스스로 재생을 시작한다. */
  const [playRequest, setPlayRequest] = useState(0);
  /** 자동 재생(설정)을 켜 두었는지. 동작(skip)이 읽는다. */
  const upNextRef = useRef(upNext);
  /** 새 목록을 시작한 횟수. 믹스 곡을 받는 사이에 새 목록(다른 믹스, 플레이리스트 재생)을 시작했으면 그 답은 버린다. */
  const generationRef = useRef(0);
  /** 대기 중인 목록 재생만 취소한다. 직접 다른 곡을 골라도 현재 목록의 이어받기는 계속한다. */
  const collectionRequestRef = useRef(0);
  const loadingCollection = useRef<number | null>(null);
  /** 믹스 곡을 받고 있다. 그동안은 자동 재생 곡을 묻지 않는다. 목록과 함께 저장하지 않아, 그사이 앱을 꺼도 다음에 묻는다. */
  const [mixing, setMixing] = useState(false);
  /** 자동 재생 곡을 받지 못한 물은 곡과 그때 띄운 곡. 같은 곡을 띄운 동안은 다시 묻지 않고, 곡이 바뀌면 묻는다. */
  const [suggestFailed, setSuggestFailed] = useState<{ from: string; shown: string | null } | null>(null);
  /** 지금 화면에 띄운 곡의 영상 ID */
  const shownRef = useRef<string | null>(boot.shownId);
  /** 지금 재생하려는 영상 ID. 곡 데이터가 늦게 와도 그사이 다른 곡을 골랐으면 버린다. */
  const wantedRef = useRef<string | null>(boot.wantedId);
  /** 마지막으로 보낸 곡 데이터 요청 번호. 같은 곡을 여러 번 요청하면 마지막 응답만 쓴다. */
  const requestRef = useRef(0);
  /** 미리보기 없는 새 목록 요청이 실패했을 때 직전 재생목록·반복 상태를 복원하기 위한 스냅샷 */
  const rollbackQueueRef = useRef<{ queue: Queue; repeat: RepeatMode; pending?: QueueContinuation[] } | null>(null);
  /** 접기로 뒤로 가는 중이다. 주소가 바뀌기 전에 한 번 더 접으면 두 번 뒤로 가 아래 페이지까지 지나친다. */
  const collapsingRef = useRef(false);

  const commitQueue = useCallback((next: Queue) => {
    if (next === queueRef.current) return;
    queueRef.current = next;
    setQueue(next);
  }, []);

  useEffect(() => {
    upNextRef.current = upNext;
  }, [upNext]);

  const { queueLoad: pendingLoad, loadQueue, retryQueue, watchPlaylist, pendingLoads, cancelLoads, hasLoads } =
    useQueueLoads(queue, queueRef, commitQueue, boot.pending);
  const queueLoad = pendingLoad ?? (mixing ? "loading" : null);
  const inMini = useRef(false);
  useLayoutEffect(() => {
    window.__MELODESK_CHECKPOINT__ = () => {
      if (mixing || hasLoads() || collapsingRef.current || wantedRef.current !== shownRef.current ||
          loadingCollection.current === collectionRequestRef.current) return null;
      return checkpoint(queueRef.current, repeatRef.current, upNextRef.current);
    };
    return () => { delete window.__MELODESK_CHECKPOINT__; };
  }, [mixing, hasLoads]);

  useEffect(() => api.onWindowMiniMode((mini) => {
    inMini.current = mini;
    publishMiniQueue(mini ? queueRef.current : null);
    if (!mini) takeMiniSound();
  }), []);
  useLayoutEffect(() => {
    if (inMini.current) publishMiniQueue(queue);
  }, [queue]);
  const cancelRequests = useCallback((pending?: readonly QueueContinuation[]) => {
    generationRef.current += 1;
    collectionRequestRef.current += 1;
    cancelLoads(pending);
    setMixing(false);
  }, [cancelLoads]);
  useEffect(() => api.onAccountSessionChange(() => {
    cancelRequests(queueRef.current.index === -1 ? undefined : pendingLoads());
  }), [cancelRequests, pendingLoads]);

  // 앱 시작 시 저장된 오디오 품질·크로스페이드·볼륨 평준화·이퀄라이저·AirPlay 지연 설정을 재생 엔진에 한 번 맞춰 둔다.
  useEffect(() => {
    if (boot.liveRepeat !== undefined) return;
    void api.setQuality(getAudioQuality()).catch(() => {});
    void api.setCrossfade(getCrossfadeSeconds()).catch(() => {});
    void api.setNormalize(getNormalize()).catch(() => {});
    void api.setEq(getEqBands()).catch(() => {});
    void api.setAirPlayLatency(getAirPlayLatencyMs()).catch(() => {});
  }, [boot]);

  /** 재생하려는 곡을 바꾼다. 한 곡 반복은 그 곡에만 건 것이라 끈다. */
  const want = useCallback((videoId: string) => {
    wantedRef.current = videoId;
    if (repeatRef.current !== "one") return;
    repeatRef.current = "off";
    setRepeat("off");
  }, []);

  const display = useCallback(
    (next: Song) => {
      rollbackQueueRef.current = null;
      shownRef.current = next.videoId;
      // 제목을 모르고 넣은 줄(주소·링크로 튼 곡)을 받은 정보로 채운다.
      commitQueue(
        withTrackInfo(queueRef.current, {
          videoId: next.videoId,
          title: next.title,
          artist: next.artist,
          durationSec: next.info?.durationSec ?? null,
          artTrack: next.artTrack ?? undefined,
        }),
      );
      setSong(next);
    },
    [commitQueue],
  );

  const reloadOnRollback = useRef<string | null>(null);
  const fetchSong = useCallback(
    function fetchSong(videoId: string) {
      requestRef.current += 1;
      const request = requestRef.current;
      void (async () => {
        try {
          const loaded = await readPlaybackSong(videoId, () => request === requestRef.current && wantedRef.current === videoId);
          if (loaded === undefined || request !== requestRef.current || wantedRef.current !== videoId) return;
          if (!loaded) throw new Error("YouTube에 없는 영상입니다.");
          const sortedLines = ensureSortedLines(loaded.lines);
          const next = sortedLines === loaded.lines ? loaded : { ...loaded, lines: sortedLines as LyricLine[] };
          reloadOnRollback.current = null;
          display(next);
        } catch (error) {
          console.warn("곡을 불러오지 못했습니다.", error);
          if (request !== requestRef.current || wantedRef.current !== videoId) return;
          // 미리보기만 띄운 곡이면 앨범아트를 어떻게 채울지 끝내 알 수 없다. 영상 화면 전체로 보이게 정해 둔다(정하지 않으면 그림이 나오지 않는다).
          setSong((current) => (current?.videoId === videoId && current.artTrack === null ? { ...current, artTrack: false } : current));
          // 고른 곡을 받지 못했으면 지금 띄운 곡을 계속 재생하려는 곡으로 되돌린다. 재생목록의 지금 곡도 함께 되돌린다.
          const shown = shownRef.current;
          if (shown !== videoId) showToast("곡을 불러올 수 없습니다.");
          wantedRef.current = shown;
          if (shown && reloadOnRollback.current === shown) {
            reloadOnRollback.current = null;
            fetchSong(shown);
          }
          const { tracks, index: failed } = queueRef.current;
          const index = tracks[failed]?.videoId === shown ? failed : tracks.findIndex((track) => track.videoId === shown);
          const snapshot = rollbackQueueRef.current;
          rollbackQueueRef.current = null;
          if (index !== -1) {
            if (index !== failed) commitQueue({ ...queueRef.current, index });
            return;
          }
          if (shown !== null && snapshot) {
            const restoredIndex = snapshot.queue.tracks[snapshot.queue.index]?.videoId === shown
              ? snapshot.queue.index : snapshot.queue.tracks.findIndex((track) => track.videoId === shown);
            if (restoredIndex !== -1) {
              cancelRequests(snapshot.pending);
              repeatRef.current = snapshot.repeat;
              setRepeat(snapshot.repeat);
              commitQueue(restoredIndex === snapshot.queue.index ? snapshot.queue : { ...snapshot.queue, index: restoredIndex });
              return;
            }
          }
          cancelRequests();
          if (shown !== null) {
            shownRef.current = null;
            wantedRef.current = null;
            setSong(null);
          }
          if (failed !== -1 || tracks.length > 0) commitQueue(EMPTY_QUEUE);
        }
      })();
    },
    [display, commitQueue, cancelRequests],
  );

  /**
   * 그 곡을 튼다. 재생목록의 지금 곡은 부르는 쪽이 먼저 맞춰 둔다.
   * preview가 있으면 곡 데이터를 기다리지 않고 바로 재생을 시작한다(플레이어는 영상 ID만 있으면 된다). 가사는 받는 대로 붙는다.
   */
  const start = useCallback(
    (videoId: string, preview?: SongPreview) => {
      // 수동 재생·곡 넘김·선택은 크로스페이드 합류 표시를 지워 반드시 즉시 전환(api.loadTrack)되게 한다.
      clearCrossfadedTrack();
      setAutoplay(true);
      if (wantedRef.current !== videoId) {
        want(videoId);
        if (preview) display(previewSong(videoId, preview));
      } else {
        // 이미 지금 곡이다(멈춰 둔 곡이나 끝난 곡을 목록에서 다시 고름). 플레이어가 새로 불러올 것이 없으니 재생만 시키게 한다.
        setPlayRequest((count) => count + 1);
      }
      // 펼친 채로 곡을 바꾸면 주소도 그 곡으로 바꾼다(기록은 늘리지 않는다).
      if (playVideoId(window.location.pathname) !== null) {
        setAddress("replace", playHref(videoId), isPanelEntry(window.history.state) ? { [PANEL_ENTRY]: true } : undefined);
      }
      fetchSong(videoId);
    },
    [want, display, fetchSong],
  );

  /**
   * Rust 오디오 엔진이 자연 종료 크로스페이드로 이미 다음 곡(Deck B)을 재생하기 시작했을 때
   * 재생목록·미니 플레이어·가사·주소·localStorage를 `api.loadTrack` 재호출 없이 매끄럽게 넘긴다.
   */
  const advanceToCrossfaded = useCallback(
    (nextVideoId: string) => {
      const queue = queueRef.current;
      const { tracks, index } = queue;
      let nextQueue: Queue | null = null;
      if (tracks[index + 1]?.videoId === nextVideoId) {
        nextQueue = { ...queue, index: index + 1 };
      } else if (repeatRef.current === "all" && tracks.length > 1 && tracks[0]?.videoId === nextVideoId) {
        nextQueue = { ...queue, index: 0 };
      } else if (repeatRef.current === "off" && upNextRef.current) {
        const [following] = upcomingOf(queue);
        if (following?.videoId === nextVideoId) {
          nextQueue = withUpcoming(queue, following.videoId);
        }
      }
      if (!nextQueue) {
        const at = tracks.findIndex((track) => track.videoId === nextVideoId);
        if (at !== -1) {
          nextQueue = { ...queue, index: at };
        } else {
          const fromUpcoming = withUpcoming(queue, nextVideoId);
          nextQueue = fromUpcoming !== queue ? fromUpcoming : withSelected(queue, unknownTrack(nextVideoId));
        }
      }

      const track = nextQueue.tracks[nextQueue.index];
      markCrossfadedTrack(nextVideoId);
      setAutoplay(true);
      commitQueue(nextQueue);
      want(nextVideoId);
      display(
        previewSong(
          nextVideoId,
          track && track.title !== track.videoId ? track : { title: nextVideoId, artist: "" },
        ),
      );
      if (playVideoId(window.location.pathname) !== null) {
        setAddress("replace", playHref(nextVideoId), isPanelEntry(window.history.state) ? { [PANEL_ENTRY]: true } : undefined);
      }
      fetchSong(nextVideoId);
    },
    [commitQueue, want, display, fetchSong],
  );

  useEffect(() => api.onPlayerCrossfaded(advanceToCrossfaded), [advanceToCrossfaded]);

  /** 목록(next)의 지금 곡으로 간다. 제목을 아직 모르는 줄이면 곡 데이터를 받은 뒤에 띄운다. */
  const startQueue = useCallback(
    (next: Queue) => {
      const track = next.tracks[next.index];
      if (!track) return;
      const previous = queueRef.current;
      if (shownRef.current === track.videoId && switchesOccurrence(previous, next)) {
        want(track.videoId);
        void api.seek(0).catch(() => {});
      }
      commitQueue(next);
      start(track.videoId, track.title === track.videoId ? undefined : track);
    },
    [commitQueue, start, want],
  );

  /**
   * 새 목록을 시작한다. YouTube Music처럼 듣던 목록은 버리고 반복도 끈다. 자동 재생 곡은 이 목록의 마지막 곡에 이어 새로 받고,
   * 받고 있던 믹스 곡은 버린다.
   */
  const startNewQueue = useCallback(
    (tracks: readonly Track[], index: number) => {
      if (shownRef.current !== null && queueRef.current.index !== -1) {
        rollbackQueueRef.current = { queue: queueRef.current, repeat: repeatRef.current, pending: pendingLoads() };
      } else {
        rollbackQueueRef.current = null;
      }
      cancelRequests();
      repeatRef.current = "off";
      setRepeat("off");
      startQueue({ tracks: queueEntries(tracks), index, suggested: null });
    },
    [cancelRequests, pendingLoads, startQueue],
  );

  /**
   * 주소(/play/영상ID)로 들어온 곡을 재생목록의 지금 곡으로 삼는다.
   * 아직 목록이 없으면(펼친 채로 화면을 다시 불러왔다) 저장해 둔 목록에서 이어 간다: 그 곡이 목록에 있으면 그 자리로 가고,
   * 없으면 듣던 곡 바로 다음에 끼운다. 가사 도구에서 곡을 틀 때(playInQueue)와 같아, 듣던 목록이 사라지지 않는다.
   */
  const enter = useCallback(
    (videoId: string) => {
      const queue = queueRef.current.index === -1 ? (readStoredQueue() ?? EMPTY_QUEUE) : queueRef.current;
      commitQueue(withSelected(queue, unknownTrack(videoId)));
    },
    [commitQueue],
  );

  // 첫 렌더에서 동기 복원한 곡의 전체 메타데이터·가사를 마운트 직후 가져온다.
  useEffect(() => {
    if (boot.needsFetchId !== null && wantedRef.current === boot.needsFetchId) {
      fetchSong(boot.needsFetchId);
    }
  }, [boot, fetchSong]);

  const play = useCallback((videoId: string, preview?: SongPreview) => startNewQueue([trackOf(videoId, preview)], 0), [startNewQueue]);

  const playInQueue = useCallback(
    (videoId: string, preview?: SongPreview) => {
      collectionRequestRef.current += 1;
      commitQueue(withSelected(queueRef.current, trackOf(videoId, preview)));
      start(videoId, preview);
    },
    [commitQueue, start],
  );

  const playTracks = useCallback<NowPlayingApi["playTracks"]>(
    (tracks, startIndex, source) => {
      if (!tracks[startIndex]) return;
      startNewQueue(tracks, startIndex);
      if (source) loadQueue(source, startIndex);
    },
    [startNewQueue, loadQueue],
  );

  const playCollection = useCallback<NowPlayingApi["playCollection"]>(async (kind, id, shuffle) => {
    const generation = generationRef.current;
    const request = ++collectionRequestRef.current;
    loadingCollection.current = request;
    const collection = await loadCollection(kind, id, shuffle).finally(() => {
      if (loadingCollection.current === request) loadingCollection.current = null;
    });
    if (!collection || generation !== generationRef.current || request !== collectionRequestRef.current) return;
    if (!collection.tracks.length) {
      showToast(collection.playlistProgress ? "곡을 불러오지 못했습니다. 다시 시도해 주세요." : "재생할 수 있는 곡이 없습니다.");
      return;
    }
    playTracks(shuffle ? shuffled(collection.tracks) : collection.tracks, 0, collection.playlistProgress ? { kind, id, shuffle } : undefined);
  }, [playTracks]);

  /**
   * 그 곡 하나로 새 목록을 시작하고, YouTube Music이 그 곡에 이어 주는 곡들(믹스)을 받는 대로 목록에 붙인다.
   * 자동 재생을 꺼 두어도 붙인다: 이어질 곡을 받으려고 누른 것이다. 받는 동안은 자동 재생 곡을 묻지 않고(mixing),
   * 붙인 뒤 믹스의 마지막 곡에 이어 묻는다. 받지 못하면 그 곡에 이어 묻는다.
   */
  const startMix = useCallback(
    (track: Track) => {
      startNewQueue([track], 0);
      const generation = generationRef.current;
      setMixing(true);
      const settle = (tracks: readonly Track[]) => {
        // 받는 사이에 새 목록을 시작했으면 버린다. 그 목록은 제 자동 재생 곡을 따로 묻는다.
        if (generation !== generationRef.current) return;
        setMixing(false);
        commitQueue(withAppended(queueRef.current, freshTracks(queueRef.current, tracks)));
      };
      api.upNext(track.videoId).then(settle, () => settle(NO_TRACKS));
    },
    [startNewQueue, commitQueue],
  );

  const queueNext = useCallback(
    (track: Track) => {
      if (queueRef.current.index === -1) startNewQueue([track], 0);
      else commitQueue(withNext(queueRef.current, track));
    },
    [startNewQueue, commitQueue],
  );

  const queueLast = useCallback<NowPlayingApi["queueLast"]>(
    (tracks, source) => {
      const next = withAppended(queueRef.current, tracks, true);
      if (queueRef.current.index === -1 && next.index !== -1) startQueue(next);
      else commitQueue(next);
      if (source) loadQueue(source, undefined, !tracks.length);
    },
    [startQueue, commitQueue, loadQueue],
  );

  // 빈 큐에 여러 앨범을 잇달아 추가해도 먼저 도착한 곡만 재생하고 다른 추가 요청은 유지한다.
  useEffect(() => {
    if (queue.index !== -1 && wantedRef.current === null && queue === queueRef.current) startQueue(queue);
  }, [queue, startQueue]);

  const jumpTo = useCallback(
    (videoId: string, index?: number) => {
      const queue = queueRef.current;
      if (index != null && queue.tracks[index]?.videoId !== videoId) return;
      const at = index ?? queue.tracks.findIndex((track) => track.videoId === videoId);
      if (at === queue.index && at !== -1) {
        collectionRequestRef.current += 1;
        setPlayRequest((count) => count + 1);
        return;
      }
      // 자동 재생 곡이면 그 곡까지를 목록으로 옮겨 온다.
      const next = at === -1 ? withUpcoming(queue, videoId) : { ...queue, index: at };
      if (next !== queue) {
        collectionRequestRef.current += 1;
        startQueue(next);
      }
    },
    [startQueue],
  );

  // 미니 플레이어 재생목록에서 곡을 선택하면 메인 창이 숨겨져 있어도 즉시 해당 곡으로 전환한다.
  useEffect(() => api.onPlayerJumpTo(jumpTo), [jumpTo]);
  useEffect(finishPlaybackRestore, []);

  const skip = useCallback(
    (step: 1 | -1, automatic = false) => {
      if (!automatic) collectionRequestRef.current += 1;
      const queue = queueRef.current;
      const { tracks, index } = queue;
      let next = index + step;
      if (next >= tracks.length) {
        if (hasLoads()) return;
        // 맨 끝에서 다음: 자동 재생 곡이 있으면 그 첫 곡을 목록으로 옮겨 온다(반복을 끄고 자동 재생을 켰을 때만 쓴다).
        const [following] = repeatRef.current === "off" && upNextRef.current ? upcomingOf(queue) : NO_TRACKS;
        if (following) {
          startQueue(withUpcoming(queue, following.videoId));
          return;
        }
        // 전체 반복이면 처음으로 돌아간다. 한 곡뿐이면 갈 곳이 없다(그 곡 반복은 플레이어가 맡는다).
        next = repeatRef.current === "all" && tracks.length > 1 ? 0 : -1;
      }
      if (next >= 0 && next !== index) startQueue({ ...queue, index: next });
    },
    [startQueue, hasLoads],
  );

  const editQueue = useCallback(
    (edit: (queue: Queue) => Queue) => commitQueue(edit(queueRef.current)),
    [commitQueue],
  );

  const clearQueue = useCallback(() => {
    cancelRequests();
    commitQueue(withOnlyCurrent(queueRef.current));
  }, [cancelRequests, commitQueue]);

  const cycleRepeat = useCallback(() => {
    repeatRef.current = NEXT_REPEAT[repeatRef.current];
    setRepeat(repeatRef.current);
  }, []);

  const reload = useCallback(
    (target: string | readonly string[]) => {
      const includes = (id: string) => typeof target === "string" ? target === id : target.includes(id);
      const id = wantedRef.current;
      const shown = shownRef.current;
      if (shown && id !== shown && includes(shown)) reloadOnRollback.current = shown;
      if (id && includes(id)) fetchSong(id);
    },
    [fetchSong],
  );

  const actions = useMemo<NowPlayingApi>(
    () => ({ play, playInQueue, playTracks, playCollection, startMix, queueNext, queueLast, retryQueue, watchPlaylist, jumpTo, skip, editQueue, clearQueue, cycleRepeat, reload }),
    [play, playInQueue, playTracks, playCollection, startMix, queueNext, queueLast, retryQueue, watchPlaylist, jumpTo, skip, editQueue, clearQueue, cycleRepeat, reload],
  );
  const videoId = song?.videoId ?? null;
  // 자동 재생: 목록의 마지막 곡에 YouTube Music이 이어 주는 곡을 미리 받아 목록 뒤에 따로 둔다(lib/queue의 suggested). 현재 재생목록
  // 패널의 구분선 아래에 보이고, 목록의 곡을 다 들으면 앞에서부터 목록으로 옮겨 와 재생한다(skip, jumpTo).
  // 옮겨 가 줄어든 만큼은 남은 곡의 끝 곡에 이어 주는 곡으로 채워, 늘 UP_NEXT_TRACKS곡을 앞에 둔다(YouTube Music과 같다).
  // 마지막 곡이 바뀌면(곡을 붙이거나 빼거나 섞음) 그 곡에 이어 새로 받는다. 설정에서 끄거나 반복을 켜면 받지도 쓰지도 않는다.
  // 계정을 연결하지 않았으면 YouTube Music이 이어 줄 곡을 주지 않아 비어 있다.
  const suggesting = upNext && repeat === "off" && !queueLoad;
  const { tracks: queueTracks, suggested: queueSuggested } = queue;
  const upcoming = useMemo(
    () => (suggesting ? upcomingOf({ tracks: queueTracks, index: 0, suggested: queueSuggested }) : NO_TRACKS),
    [suggesting, queueTracks, queueSuggested],
  );
  const queueState = useMemo<QueueState>(() => ({ ...queue, repeat, upcoming, queueLoad }), [queue, repeat, upcoming, queueLoad]);
  const ask = suggesting ? askFor(queue, upcoming) : null;
  const failed = ask !== null && suggestFailed?.from === ask.from && suggestFailed.shown === videoId;
  const askFrom = ask && !failed ? ask.from : null;
  const askExtend = ask?.extend === true;
  useEffect(() => {
    if (askFrom === null) return;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      api.upNext(askFrom).then(
        (tracks) => {
          if (cancelled) return;
          // 받는 사이에 마지막 곡이나 끝 곡이 바뀌었으면 그대로 둔다. 바뀐 곡으로 다시 묻는다.
          const current = queueRef.current;
          commitQueue(
            askExtend
              ? withMoreSuggested(current, askFrom, tracks, UP_NEXT_TRACKS)
              : withSuggested(current, askFrom, tracks, UP_NEXT_TRACKS),
          );
        },
        // 받지 못했으면(오프라인 등) 지금 곡을 띄운 동안은 두고, 곡이 바뀌면 다시 묻는다.
        () => {
          if (!cancelled) setSuggestFailed({ from: askFrom, shown: shownRef.current });
        },
      );
    }, SUGGEST_DELAY_MS);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [askFrom, askExtend, commitQueue]);

  const onLocation = useCallback(
    (pathname: string) => {
      collapsingRef.current = false;
      const videoId = playVideoId(pathname);
      setOnPlayPath(videoId !== null);
      if (videoId === null) return;
      // 뒤로·앞으로 가기로 다른 곡의 재생 화면 항목에 오면 그 곡을 튼다.
      if (wantedRef.current !== videoId) {
        collectionRequestRef.current += 1;
        want(videoId);
        enter(videoId);
        fetchSong(videoId);
      }
    },
    [want, enter, fetchSong],
  );

  const expand = useCallback(() => {
    if (!videoId) return;
    setAddress("push", playHref(videoId), { [PANEL_ENTRY]: true });
  }, [videoId]);

  const collapse = useCallback(() => {
    if (collapsingRef.current) return;
    collapsingRef.current = true;
    // 펼치며 더한 항목이면 그 항목에서 뒤로 간다. 아니면 재생 화면 주소에서 바로 열린 것이라 그 항목을 첫 화면으로 바꾼다.
    if (isPanelEntry(window.history.state)) window.history.back();
    else router.replace("/");
  }, [router]);

  return (
    <NowPlayingContext.Provider value={actions}>
      <QueueContext.Provider value={queueState}>
        <CoveredContext.Provider value={onPlayPath && song !== null}>{children}</CoveredContext.Provider>
        <LocationTracker onChange={onLocation} />
        <NextTrackPreloader queue={queue} repeat={queueLoad && repeat === "all" ? "off" : repeat} upNext={suggesting} upcoming={upcoming} videoId={videoId} />
        {song ? (
          <PanelForPath
            song={song}
            playRequest={playRequest}
            autoplay={autoplay}
            onExpand={expand}
            onCollapse={collapse}
          />
        ) : null}
      </QueueContext.Provider>
    </NowPlayingContext.Provider>
  );
}

/**
 * 자연 종료 시 크로스페이드로 이어질 다음 곡 ID를 계산해 Rust 엔진에 미리 알려 둔다.
 * 한 곡 반복(`repeat === "one"`) 중에는 크로스페이드하지 않는다.
 */
function NextTrackPreloader({
  queue,
  repeat,
  upNext,
  upcoming,
  videoId,
}: {
  queue: Queue;
  repeat: RepeatMode;
  upNext: boolean;
  upcoming: readonly Track[];
  videoId: string | null;
}) {
  const nextVideoId = useMemo(
    () => selectNextCrossfadeVideoId(queue, repeat, upNext, upcoming),
    [queue, repeat, upNext, upcoming],
  );

  useEffect(() => {
    void api.setNext(nextVideoId).catch(() => {});
  }, [videoId, nextVideoId]);

  return null;
}

function LocationTracker({ onChange }: { onChange: (pathname: string) => void }) {
  const pathname = usePathname();
  useEffect(() => onChange(pathname), [pathname, onChange]);
  return null;
}

/** 주소를 그 자리에서 읽어 펼침 여부를 정한다. 그래서 재생 화면 주소에서 열려도 처음부터 펼친 채로 그려진다. */
function PanelForPath({
  song,
  playRequest,
  autoplay,
  onExpand,
  onCollapse,
}: {
  song: Song;
  playRequest: number;
  autoplay: boolean;
  onExpand: () => void;
  onCollapse: () => void;
}) {
  const expanded = playVideoId(usePathname()) !== null;

  // 펼친 동안 창 제목이 곡 제목이다(곡이 바뀌면 따라 바뀐다). 접으면 아래 페이지의 제목이 나온다.
  useCoverTitle(expanded ? playPageTitle(song) : null);

  return (
    <NowPlayingSheet
      song={song}
      expanded={expanded}
      onExpand={onExpand}
      onCollapse={onCollapse}
      playRequest={playRequest}
      autoplay={autoplay}
    />
  );
}

/** 페이지 층. 재생 패널이 펼쳐져 덮고 있는 동안 아래 페이지는 키보드·보조 기기로도 닿지 않는다. */
export function PageLayer({ children }: { children: ReactNode }) {
  const covered = useCovered();
  return (
    <div style={{ display: "contents" }} data-page-layer="" inert={covered}>
      {children}
    </div>
  );
}
