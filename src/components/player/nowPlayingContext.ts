import { createContext, useCallback, useContext, useSyncExternalStore } from "react";
import { EMPTY_QUEUE, type Queue, type QueueSource, type RepeatMode } from "@/lib/queue";
import type { Track } from "@/lib/song";
import type { OnLoad, QueueLoad } from "./useQueueLoads";

/**
 * 곡 데이터를 받기 전에 미니 플레이어에 먼저 띄울 정보(검색 결과 줄에 이미 있는 것). 현재 재생목록의 줄도 이것으로 만든다.
 * 자동 생성 음원 여부(artTrack)는 모르면 없거나 null이다.
 */
export type SongPreview = Pick<Track, "title" | "artist"> & { durationSec?: number | null; artTrack?: boolean | null };

export type NowPlayingApi = {
  /**
   * 곡을 고른다(검색 결과, 곡 카드, 곡 목록). YouTube Music처럼 그 곡 하나로 현재 재생목록을 새로 시작하고(듣던 목록은 버리고
   * 반복은 끈다), 자동 재생 곡은 그 곡에 이어 새로 받는다. 페이지는 옮기지 않고, 패널이 펼쳐져 있으면 펼친 채로 곡만 바뀐다.
   * preview가 있으면 곡 데이터(가사 등)를 받는 동안 그것으로 먼저 띄우고 재생을 시작한다.
   */
  play: (videoId: string, preview?: SongPreview) => void;
  /**
   * 현재 재생목록은 그대로 두고 그 곡을 재생한다. 목록에 있으면 그 자리로 가고, 없으면 지금 곡 바로 뒤에 끼운다.
   * 가사 도구가 맞추던 곡을 잠깐 틀 때 쓴다(듣던 목록이 사라지지 않게).
   */
  playInQueue: (videoId: string, preview?: SongPreview) => void;
  /**
   * 이 곡들로 현재 재생목록을 새로 시작하고 startIndex번째부터 재생한다(앨범·플레이리스트·아티스트 인기곡 재생). 반복은 끈다.
   * source가 있으면 바로 재생한 뒤 나머지 곡을 이어받는다.
   */
  playTracks: (tracks: readonly Track[], startIndex: number, source?: QueueSource) => void;
  /** 목록을 기다리는 사이에 다른 목록을 고르거나 비우면 이전 요청을 무시한다. */
  playCollection: (kind: "album" | "playlist", id: string, shuffle?: boolean) => Promise<void>;
  /** 이 곡 하나로 새 목록을 시작하고 YouTube Music이 이 곡에 이어 주는 곡들(믹스)을 붙인다. 반복은 끈다. */
  startMix: (track: Track) => void;
  /** 지금 곡 바로 다음에 재생하도록 끼워 넣는다. 재생 중인 곡이 없으면 바로 재생한다. */
  queueNext: (track: Track) => void;
  /** 현재 재생목록 맨 뒤에 붙인다(이미 있는 곡은 빼고). 자동 재생 곡보다는 앞이다. 재생 중인 곡이 없으면 첫 곡부터 재생한다. */
  queueLast: (tracks: readonly Track[], source?: QueueSource) => void;
  retryQueue: (playlistId?: string) => boolean;
  watchPlaylist: (id: string, onLoad: OnLoad) => () => void;
  /** 현재 재생목록에 있는 그 곡으로 건너간다. 자동 재생 곡이면 그 곡까지를 목록으로 옮겨 온다. */
  jumpTo: (videoId: string, index?: number) => void;
  /**
   * 다음 곡(1)·이전 곡(-1)으로 간다. 맨 끝에서 다음은 자동 재생 곡이 있으면 그 첫 곡을 목록으로 옮겨 오고,
   * 없으면 전체 반복일 때만 처음으로 돌아간다. 맨 앞에서 이전은 없다. 갈 곡이 없으면 아무것도 하지 않는다.
   */
  skip: (step: 1 | -1, automatic?: boolean) => void;
  /** 현재 재생목록의 순서·구성을 고친다(lib/queue의 with… 함수). 지금 곡은 바꾸지 않는 편집에만 쓴다. */
  editQueue: (edit: (queue: Queue) => Queue) => void;
  /** 지금 곡만 남기고, 기다리던 목록도 더 받지 않는다. */
  clearQueue: () => void;
  /** 반복을 안 함 → 전체 → 한 곡 → 안 함 순서로 바꾼다. */
  cycleRepeat: () => void;
  /** 가사·번역을 저장한 뒤 지금 곡의 데이터를 다시 받는다. 그사이 곡이 바뀌었으면 아무것도 하지 않는다. */
  reload: (target: string | readonly string[]) => void;
};

/** 지금 곡. 곡을 아직 틀지 않았으면 null이다. */
let playingId: string | null = null;
/** 지금 곡이 재생 중인지 */
let playingNow = false;
const playingListeners = new Map<string, Set<() => void>>();

function subscribePlayingKey(videoId: string, listener: () => void): () => void {
  let targets = playingListeners.get(videoId);
  if (!targets) {
    targets = new Set();
    playingListeners.set(videoId, targets);
  }
  targets.add(listener);
  return () => {
    const currentTargets = playingListeners.get(videoId);
    if (!currentTargets) return;
    currentTargets.delete(listener);
    if (currentTargets.size === 0) playingListeners.delete(videoId);
  };
}

function notifyPlayingKey(videoId: string | null): void {
  if (videoId === null) return;
  const targets = playingListeners.get(videoId);
  if (!targets) return;
  for (const listener of targets) listener();
}

/** 지금 곡과 재생 상태를 해당 곡 줄들에만 알린다(NowPlayingProvider). 곡을 아직 틀지 않았으면 videoId가 null이다. */
export function publishPlaying(videoId: string | null, playing: boolean): void {
  if (videoId === playingId && playing === playingNow) return;
  const prevId = playingId;
  playingId = videoId;
  playingNow = playing;
  notifyPlayingKey(prevId);
  if (videoId !== prevId) notifyPlayingKey(videoId);
}

/**
 * 현재 재생목록과 반복. 한 곡 반복은 그 곡에만 걸려, 곡이 바뀌면 꺼진다.
 * upcoming은 목록 뒤에 이어질 자동 재생 곡이다. 자동 재생을 껐거나 반복을 켰으면 비어 있다.
 */
export type QueueState = Queue & { repeat: RepeatMode; upcoming: readonly Track[]; queueLoad: QueueLoad };

export const NowPlayingContext = createContext<NowPlayingApi | null>(null);
export const QueueContext = createContext<QueueState>({ ...EMPTY_QUEUE, repeat: "off", upcoming: [], queueLoad: null });
/** 재생 패널이 펼쳐져 페이지를 덮고 있는지 */
export const CoveredContext = createContext(false);

/**
 * 그 곡이 지금 곡이면 재생 중인지, 지금 곡이 아니면 null. 목록에서 그 곡의 줄을 표시하는 데 쓴다.
 * 줄마다 제 곡의 값만 읽는다. 재생·일시정지나 곡 넘김마다 바뀌는 값이라 context로 내려 주면 그때마다 화면에 남겨 둔
 * 모든 페이지의 모든 줄을 다시 그리는데, 이렇게 하면 표시가 달라지는 줄(많아야 두 줄)만 다시 그린다.
 */
export function usePlayingState(videoId: string): boolean | null {
  const subscribe = useCallback((listener: () => void) => subscribePlayingKey(videoId, listener), [videoId]);
  return useSyncExternalStore(subscribe, () => (playingId === videoId ? playingNow : null));
}

/** 현재 재생목록과 반복. 목록이 바뀔 때마다 바뀌므로 동작(useNowPlaying)과 따로 둔다. */
export function useQueue(): QueueState {
  return useContext(QueueContext);
}

/** 재생 패널이 펼쳐져 페이지를 덮고 있으면 true. 덮인 페이지는 단축키 같은 자체 동작을 멈춘다. */
export function useCovered(): boolean {
  return useContext(CoveredContext);
}

export function useNowPlaying(): NowPlayingApi {
  const api = useContext(NowPlayingContext);
  if (!api) throw new Error("NowPlayingProvider 밖에서 재생 패널을 쓸 수 없습니다.");
  return api;
}
