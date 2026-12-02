import type { Track } from "./song";
import { isVideoId } from "./youtube";

/**
 * 현재 재생목록. tracks[index]가 지금 곡이고, 그 뒤가 이어서 재생할 곡이다. 비어 있으면 index는 -1이다.
 * 같은 곡은 한 번만 담는다(영상 ID가 줄의 키다).
 *
 * 목록 뒤에는 자동 재생으로 이어질 곡(suggested)이 따로 놓인다(YouTube Music의 "자동 재생" 구간). 목록의 곡을 다 들으면
 * 그 앞에서부터 목록으로 옮겨 와 재생한다(withUpcoming). 직접 넣는 곡은 목록에 붙으므로 늘 자동 재생 곡보다 앞이다.
 */
export type Queue = {
  readonly tracks: readonly Track[];
  readonly index: number;
  /** 자동 재생으로 이어질 곡. 아직 받지 않았으면 null이다(NowPlaying이 목록의 마지막 곡으로 받아 온다). */
  readonly suggested: Suggested | null;
};

/**
 * YouTube Music이 seed 곡에 이어 주는 곡들. seed는 받을 때 목록의 마지막 곡이고, 마지막 곡이 바뀌면 새로 받는다.
 * 이 곡들을 목록으로 옮겨 오면 옮긴 마지막 곡이 seed가 되어, 남은 곡을 그대로 이어 간다. 옮겨 가 줄어든 만큼은 남은 곡의
 * 끝 곡에 이어 주는 곡으로 채운다(withMoreSuggested). extendedFrom은 그렇게 채우려고 마지막으로 물은 끝 곡이다(같은 곡으로 거듭 묻지 않는다).
 * dropped는 자동 재생에서 뺀 곡이다. 채우거나 새로 받을 때 다시 넣지 않는다.
 */
export type Suggested = {
  readonly seed: string;
  readonly tracks: readonly Track[];
  readonly extendedFrom: string | null;
  readonly dropped: readonly string[];
};

/** 반복: 안 함, 목록 전체, 지금 곡 하나 */
export type RepeatMode = "off" | "all" | "one";

export const EMPTY_QUEUE: Queue = { tracks: [], index: -1, suggested: null };

const EMPTY_TRACKS: readonly Track[] = [];

/** 이 기기에 적어 둔다(localStorage). 앱을 껐다 켜도 듣던 목록이 남는다. */
export const QUEUE_STORAGE_KEY = "lyrics-player:queue";
let lastStoredQueueJson: string | null = null;

/** 저장소에서 읽은 값에서 곡 줄만 추린다. 모양이 다른 것과 겹친 곡은 버린다. */
function parseTracks(value: unknown): Track[] {
  if (!Array.isArray(value)) return [];
  const tracks: Track[] = [];
  const seen = new Set<string>();
  for (const entry of value as unknown[]) {
    if (typeof entry !== "object" || entry === null) continue;
    const { videoId, title, artist, durationSec, artTrack } = entry as Record<string, unknown>;
    if (typeof videoId !== "string" || !isVideoId(videoId) || typeof title !== "string" || typeof artist !== "string") continue;
    if (seen.has(videoId)) continue;
    seen.add(videoId);
    tracks.push({
      videoId,
      title,
      artist,
      durationSec: typeof durationSec === "number" && durationSec > 0 ? durationSec : null,
      ...(typeof artTrack === "boolean" ? { artTrack } : {}),
    });
  }
  return tracks;
}

/** 겹친 곡을 빼고 앞의 것만 남긴다. */
export function uniqueTracks(tracks: readonly Track[]): Track[] {
  const seen = new Set<string>();
  return tracks.filter((track) => {
    if (seen.has(track.videoId)) return false;
    seen.add(track.videoId);
    return true;
  });
}

/** 순서를 섞은 새 목록(Fisher–Yates) */
export function shuffled<T>(items: readonly T[]): T[] {
  const result = [...items];
  for (let last = result.length - 1; last > 0; last -= 1) {
    const pick = Math.floor(Math.random() * (last + 1));
    [result[last], result[pick]] = [result[pick], result[last]];
  }
  return result;
}

/** from번째를 to번째 자리로 옮긴 새 목록 */
export function moved<T>(items: readonly T[], from: number, to: number): T[] {
  const result = [...items];
  const [item] = result.splice(from, 1);
  if (item !== undefined) result.splice(to, 0, item);
  return result;
}

/** 그 곡을 지금 곡으로 삼는다. 목록에 있으면 그 자리로 가고, 없으면 지금 곡 바로 뒤에 넣는다(뒤에 줄 선 곡은 그대로 남는다). */
export function withSelected(queue: Queue, track: Track): Queue {
  const at = queue.tracks.findIndex((candidate) => candidate.videoId === track.videoId);
  if (at !== -1) return at === queue.index ? queue : { ...queue, index: at };
  return { ...queue, tracks: queue.tracks.toSpliced(queue.index + 1, 0, track), index: queue.index + 1 };
}

/** 그 곡을 지금 곡 바로 다음에 둔다. 이미 목록에 있으면 그 자리로 옮긴다. */
export function withNext(queue: Queue, track: Track): Queue {
  const current = queue.tracks[queue.index];
  if (!current || current.videoId === track.videoId) return queue;
  if (queue.tracks[queue.index + 1] === track) return queue;
  const tracks: Track[] = [];
  let nextIndex = 0;
  for (let i = 0; i < queue.tracks.length; i++) {
    const candidate = queue.tracks[i];
    if (i === queue.index) {
      nextIndex = tracks.length;
      tracks.push(current, track);
    } else if (candidate.videoId !== track.videoId) {
      tracks.push(candidate);
    }
  }
  return { ...queue, tracks, index: nextIndex };
}

/** 목록에 없는 곡만 맨 뒤에 붙인다. */
export function withAppended(queue: Queue, tracks: readonly Track[]): Queue {
  if (tracks.length === 0) return queue;
  const seen = new Set<string>();
  for (const track of queue.tracks) seen.add(track.videoId);
  const added: Track[] = [];
  for (const track of tracks) {
    if (!seen.has(track.videoId)) {
      seen.add(track.videoId);
      added.push(track);
    }
  }
  return added.length === 0 ? queue : { ...queue, tracks: [...queue.tracks, ...added] };
}

/** 그 곡을 뺀다. 지금 곡은 빼지 않는다. 자동 재생 곡이면 거기서 빼고, 뺀 곡으로 적어 둔다. */
export function withoutTrack(queue: Queue, videoId: string): Queue {
  const at = queue.tracks.findIndex((candidate) => candidate.videoId === videoId);
  if (at === -1) {
    const { suggested } = queue;
    if (!suggested?.tracks.some((candidate) => candidate.videoId === videoId)) return queue;
    const tracks = suggested.tracks.filter((candidate) => candidate.videoId !== videoId);
    return { ...queue, suggested: { ...suggested, tracks, dropped: [...suggested.dropped, videoId] } };
  }
  if (at === queue.index) return queue;
  return { ...queue, tracks: queue.tracks.toSpliced(at, 1), index: at < queue.index ? queue.index - 1 : queue.index };
}

/** from번째 곡을 to번째 자리로 옮긴다. 지금 곡은 옮겨도 지금 곡이다. */
export function withMoved(queue: Queue, from: number, to: number): Queue {
  const current = queue.tracks[queue.index];
  if (from === to || !queue.tracks[from] || !queue.tracks[to]) return queue;
  const tracks = moved(queue.tracks, from, to);
  return { ...queue, tracks, index: current ? tracks.indexOf(current) : -1 };
}

/** 지금 곡만 남기고 비운다. */
export function withOnlyCurrent(queue: Queue): Queue {
  const current = queue.tracks[queue.index];
  return current && queue.tracks.length > 1 ? { ...queue, tracks: [current], index: 0 } : queue;
}

/** 지금 곡 뒤에 줄 선 곡들의 순서를 섞는다. */
export function withShuffledRest(queue: Queue): Queue {
  const rest = queue.tracks.slice(queue.index + 1);
  if (rest.length < 2) return queue;
  return { ...queue, tracks: [...queue.tracks.slice(0, queue.index + 1), ...shuffled(rest)] };
}

/** 곡 데이터를 받아 알게 된 제목·아티스트·길이·자동 생성 음원 여부로 그 곡의 줄을 고친다. 길이나 음원 여부를 모르면 알던 것을 남긴다. */
export function withTrackInfo(queue: Queue, info: Track): Queue {
  const at = queue.tracks.findIndex((candidate) => candidate.videoId === info.videoId);
  const known = queue.tracks[at];
  if (!known) return queue;
  const durationSec = info.durationSec ?? known.durationSec;
  const artTrack = info.artTrack ?? known.artTrack;
  if (known.title === info.title && known.artist === info.artist && known.durationSec === durationSec && known.artTrack === artTrack) {
    return queue;
  }
  return { ...queue, tracks: queue.tracks.with(at, { ...info, durationSec, artTrack }) };
}

/** 목록 뒤에 이어질 자동 재생 곡: 받아 둔 곡 가운데 목록에 없는 것. 직접 넣어 목록에 들어간 곡은 빠진다. */
export function upcomingOf(queue: Queue): readonly Track[] {
  const suggested = queue.suggested?.tracks;
  if (!suggested || suggested.length === 0) return EMPTY_TRACKS;
  const queued = new Set<string>();
  for (const track of queue.tracks) queued.add(track.videoId);
  let hasOverlap = false;
  for (const track of suggested) {
    if (queued.has(track.videoId)) {
      hasOverlap = true;
      break;
    }
  }
  return hasOverlap ? suggested.filter((track) => !queued.has(track.videoId)) : suggested;
}

/**
 * 자동 재생 곡 가운데 그 곡까지를 목록 뒤로 옮기고 그 곡을 지금 곡으로 삼는다(그 앞의 자동 재생 곡은 지나간 곡이 된다).
 * 남은 자동 재생 곡은 옮긴 곡에 이어 그대로 남고, 다 옮겼으면 새로 받도록 비운다. 자동 재생 곡이 아니면 목록을 그대로 돌려준다.
 */
export function withUpcoming(queue: Queue, videoId: string): Queue {
  const { suggested } = queue;
  const upcoming = upcomingOf(queue);
  const at = upcoming.findIndex((track) => track.videoId === videoId);
  if (!suggested || at === -1) return queue;
  const rest = upcoming.slice(at + 1);
  return {
    tracks: [...queue.tracks, ...upcoming.slice(0, at + 1)],
    index: queue.tracks.length + at,
    suggested: rest.length > 0 ? { ...suggested, seed: videoId, tracks: rest } : null,
  };
}

/**
 * 목록의 마지막 곡(seed)에 이어 받은 곡으로 자동 재생 곡을 새로 둔다. 목록에 있거나 자동 재생에서 뺀 곡은 넣지 않고, 앞에서부터 limit곡까지.
 * 받는 사이에 마지막 곡이 바뀌었으면 그대로 둔다(바뀐 마지막 곡으로 다시 묻는다).
 */
export function withSuggested(queue: Queue, seed: string, tracks: readonly Track[], limit: number): Queue {
  if (queue.tracks.at(-1)?.videoId !== seed) return queue;
  const dropped = queue.suggested?.dropped ?? [];
  const known = new Set<string>(dropped);
  for (const track of queue.tracks) known.add(track.videoId);
  const fresh: Track[] = [];
  for (const track of tracks) {
    if (fresh.length >= limit) break;
    if (!known.has(track.videoId)) {
      known.add(track.videoId);
      fresh.push(track);
    }
  }
  return { ...queue, suggested: { seed, tracks: fresh, extendedFrom: null, dropped } };
}

/**
 * 자동 재생 곡의 끝 곡(from)에 이어 받은 곡을 자동 재생 곡 뒤에 붙인다. 목록에도 자동 재생 곡에도 없고 뺀 적도 없는 곡만,
 * 자동 재생 곡이 limit곡이 될 때까지. 받는 사이에 끝 곡이 바뀌었으면(목록을 고쳐 새로 받았다) 그대로 둔다.
 */
export function withMoreSuggested(queue: Queue, from: string, tracks: readonly Track[], limit: number): Queue {
  const { suggested } = queue;
  const upcoming = upcomingOf(queue);
  if (!suggested || upcoming.at(-1)?.videoId !== from) return queue;
  const remaining = Math.max(0, limit - upcoming.length);
  const known = new Set<string>(suggested.dropped);
  for (const track of queue.tracks) known.add(track.videoId);
  for (const track of suggested.tracks) known.add(track.videoId);
  const added: Track[] = [];
  for (const track of tracks) {
    if (added.length >= remaining) break;
    if (!known.has(track.videoId)) {
      known.add(track.videoId);
      added.push(track);
    }
  }
  return {
    ...queue,
    suggested: {
      ...suggested,
      tracks: added.length > 0 ? [...suggested.tracks, ...added] : suggested.tracks,
      extendedFrom: from,
    },
  };
}

function parseSuggested(value: unknown): Suggested | null {
  if (typeof value !== "object" || value === null) return null;
  const { seed, tracks, extendedFrom, dropped } = value as Record<string, unknown>;
  if (typeof seed !== "string" || !isVideoId(seed)) return null;
  return {
    seed,
    tracks: parseTracks(tracks),
    extendedFrom: typeof extendedFrom === "string" && isVideoId(extendedFrom) ? extendedFrom : null,
    dropped: Array.isArray(dropped) ? dropped.filter((id): id is string => typeof id === "string" && isVideoId(id)) : [],
  };
}

/** 저장해 둔 재생목록. 없거나 깨졌으면 null이다. */
export function readStoredQueue(): Queue | null {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(QUEUE_STORAGE_KEY) ?? "null");
    if (typeof parsed !== "object" || parsed === null) return null;
    const { tracks: storedTracks, index, suggested } = parsed as Record<string, unknown>;
    const tracks = parseTracks(storedTracks);
    if (typeof index !== "number" || !Number.isInteger(index) || !tracks[index]) return null;
    return { tracks, index, suggested: parseSuggested(suggested) };
  } catch {
    return null;
  }
}

export function storeQueue(queue: Queue): void {
  try {
    const serialized = JSON.stringify(queue);
    if (serialized === lastStoredQueueJson) return;
    localStorage.setItem(QUEUE_STORAGE_KEY, serialized);
    lastStoredQueueJson = serialized;
  } catch {
    // 저장소에 못 쓰면(용량 초과 등) 앱을 끄면 목록이 사라진다.
  }
}
