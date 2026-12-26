import type { Track } from "./song";
import { isVideoId, MUSIC_ID } from "./youtube";

/**
 * 현재 재생목록. tracks[index]가 지금 곡이고, 그 뒤가 이어서 재생할 곡이다. 비어 있으면 index는 -1이다.
 * 플레이리스트의 같은 곡도 위치로 구분한다.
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

export type QueueSource = { kind: "playlist" | "album"; id: string; shuffle?: boolean };
export type QueueContinuation = { source: QueueSource; initial: readonly Track[] };
type RestoredQueue = Queue & { pending?: QueueContinuation[] };

export const EMPTY_QUEUE: Queue = { tracks: [], index: -1, suggested: null };

/** 자동 재생으로 받아 두는 곡 수(목록으로 옮겨 가 줄면 다시 채운다), 믹스로 한 번에 붙이는 곡 수 */
export const UP_NEXT_TRACKS = 20;

const EMPTY_TRACKS: readonly Track[] = [];
// 같은 영상이라도 서로 다른 줄이다. 메타데이터가 갱신돼 객체가 바뀌어도 열린 메뉴가 원래 줄을 가리켜야 한다.
// 창 사이에는 위치와 영상 ID를 전달하므로 이 식별자는 저장하지 않는다.
const entryIds = new WeakMap<Track, number>();
let nextEntryId = 0;
export function queueEntryId(track: Track): number {
  let id = entryIds.get(track);
  if (id === undefined) {
    id = ++nextEntryId;
    entryIds.set(track, id);
  }
  return id;
}

export function queueIndexOf(tracks: readonly Track[], entry: Track): number {
  const id = entryIds.get(entry);
  return tracks.findIndex((track) => track === entry || (id !== undefined && entryIds.get(track) === id));
}

/** 목록 밖의 곡을 넣을 때는 같은 객체를 여러 번 넘겨도 각 줄을 별개로 만든다. */
export function queueEntries(tracks: readonly Track[]): Track[] {
  return tracks.map((track) => ({ ...track }));
}

const upcomingCache = new WeakMap<readonly Track[], WeakMap<Suggested, readonly Track[]>>();

/** 이 기기에 적어 둔다(localStorage). 앱을 껐다 켜도 듣던 목록이 남는다. */
export const QUEUE_STORAGE_KEY = "lyrics-player:queue";
let lastStoredQueueJson: string | null = null;

/** 저장소에서 읽은 값에서 곡 줄만 추린다. 잘못된 항목은 건너뛰며 자동 재생 후보만 중복을 제거한다. */
function parseTracks(value: unknown, keepDuplicates = false): Track[] {
  if (!Array.isArray(value)) return [];
  const tracks: Track[] = [];
  const seen = new Set<string>();
  for (const entry of value as unknown[]) {
    if (typeof entry !== "object" || entry === null) continue;
    const { videoId, setVideoId, title, artist, durationSec, artTrack } = entry as Record<string, unknown>;
    if (typeof videoId !== "string" || !isVideoId(videoId) || typeof title !== "string" || typeof artist !== "string") continue;
    if (!keepDuplicates) {
      if (seen.has(videoId)) continue;
      seen.add(videoId);
    }
    tracks.push({
      videoId,
      ...(typeof setVideoId === "string" && /^[\w%=.+/-]{1,4000}$/.test(setVideoId) ? { setVideoId } : {}),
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
  if (
    !Number.isInteger(from) ||
    !Number.isInteger(to) ||
    from < 0 ||
    from >= items.length ||
    to < 0 ||
    to >= items.length ||
    from === to
  ) {
    return [...items];
  }
  const result = [...items];
  const [item] = result.splice(from, 1);
  if (item !== undefined) result.splice(to, 0, item);
  return result;
}

/** 그 곡을 지금 곡으로 삼는다. 목록에 있으면 그 자리로 가고, 없으면 지금 곡 바로 뒤에 넣는다(뒤에 줄 선 곡은 그대로 남는다). */
export function withSelected(queue: Queue, track: Track): Queue {
  if (queue.tracks[queue.index]?.videoId === track.videoId) return queue;
  const at = queue.tracks.findIndex((candidate) => candidate.videoId === track.videoId);
  if (at !== -1) return at === queue.index ? queue : { ...queue, index: at };
  return { ...queue, tracks: queue.tracks.toSpliced(queue.index + 1, 0, track), index: queue.index + 1 };
}

/** 메뉴 표시와 실제 이동은 같은 줄을 가리켜야 한다. 큐 안의 줄, 저장된 항목, 영상 순으로 찾는다. */
export function nextTrackIndex({ tracks, index }: Queue, entry: Track): number {
  const local = queueIndexOf(tracks, entry);
  if (local !== -1) return local;
  if (entry.setVideoId) {
    const at = tracks.findIndex((t) => t.videoId === entry.videoId && t.setVideoId === entry.setVideoId);
    if (at !== -1) return at;
  }
  const sameSong = (t: Track) => t.videoId === entry.videoId && !(t.setVideoId && entry.setVideoId);
  if (tracks[index] && sameSong(tracks[index])) return index;
  if (tracks[index + 1] && sameSong(tracks[index + 1])) return index + 1;
  return tracks.findIndex(sameSong);
}

/** 그 곡을 지금 곡 바로 다음에 둔다. 이미 목록에 있으면 그 자리로 옮긴다. */
export function withNext(queue: Queue, track: Track): Queue {
  if (!queue.tracks[queue.index]) return queue;
  const at = nextTrackIndex(queue, track);
  if (at >= 0) {
    if (at === queue.index || at === queue.index + 1) return queue;
    return withMoved(queue, at, at < queue.index ? queue.index : queue.index + 1);
  }
  return { ...queue, tracks: queue.tracks.toSpliced(queue.index + 1, 0, { ...track }) };
}

/** 전체 목록을 추가할 때는 같은 영상이 여러 번 나온 횟수까지 비교한다. */
export function missingTracks(queued: readonly Track[], tracks: readonly Track[]): Track[] {
  const counts = new Map<string, number>();
  const entries = new Set<string>();
  for (const { videoId, setVideoId } of queued) {
    counts.set(videoId, (counts.get(videoId) ?? 0) + 1);
    if (setVideoId) entries.add(`${videoId}:${setVideoId}`);
  }
  // 셔플에서는 다음 페이지의 중복 곡이 먼저 올 수 있다. 이미 받은 항목을 먼저 대응한 뒤 곡 수를 비교한다.
  const unmatched = entries.size === 0 ? tracks : tracks.filter(({ videoId, setVideoId }) => {
    if (!setVideoId || !entries.delete(`${videoId}:${setVideoId}`)) return true;
    counts.set(videoId, counts.get(videoId)! - 1);
    return false;
  });
  return unmatched.filter(({ videoId }) => {
    const remaining = counts.get(videoId) ?? 0;
    if (!remaining) return true;
    counts.set(videoId, remaining - 1);
    return false;
  });
}

/** 이어받기 전후의 같은 줄을 식별한다. 다른 항목 ID끼리는 영상이 같아도 서로 대신할 수 없다. */
function entryKey(track: Track): string | number {
  return track.setVideoId ? `${track.videoId}:${track.setVideoId}` : queueEntryId(track);
}

/** 같은 영상을 다시 골라도 서버 항목이나 큐 안의 줄이 다르면 처음부터 재생한다. */
export function switchesOccurrence(before: Queue, after: Queue): boolean {
  const from = before.tracks[before.index];
  const to = after.tracks[after.index];
  return !!from && !!to && from.videoId === to.videoId && entryKey(from) !== entryKey(to);
}

function removedEntries(current: readonly Track[], initial: readonly Track[]): readonly Track[] {
  if (current === initial || !initial.length) return EMPTY_TRACKS;
  const keys = new Set(current.map(entryKey));
  return initial.filter((track) => !keys.has(entryKey(track)));
}

export function withAppended(queue: Queue, tracks: readonly Track[], playlist = false, initial?: readonly Track[]): Queue {
  if (tracks.length === 0) return queue;
  // initial은 요청 당시 큐의 줄들이다. 지운 항목도 이미 받은 것으로 세되, 결과에는 넣지 않는다.
  const removed = initial && removedEntries(queue.tracks, initial);
  const accounted = removed?.length ? [...queue.tracks, ...removed] : queue.tracks;
  const added = missingTracks(accounted, playlist ? tracks : uniqueTracks(tracks));
  return added.length === 0
    ? queue
    : { ...queue, tracks: [...queue.tracks, ...queueEntries(added)], index: queue.index === -1 ? 0 : queue.index };
}

/** 셔플·인기곡처럼 뒷부분뿐 아니라 순서가 바뀌는 목록도 처음 고른 줄을 유지한다. */
export function mergePlaylist(
  queue: Queue,
  initial: readonly Track[],
  loaded: readonly Track[],
  startIndex?: number,
  shuffle = false,
): Queue {
  const current = queue.tracks[queue.index];
  if (current && queue.index === startIndex && loaded.length > 0 && queue.tracks.length === initial.length &&
      queue.tracks.every((track, i) => queueEntryId(track) === queueEntryId(initial[i]))) {
    const matches = (track?: Track) => track?.videoId === current.videoId &&
      (!current.setVideoId || track.setVideoId === current.setVideoId);
    if (shuffle) {
      const index = loaded.findIndex(matches);
      if (index !== -1) {
        const rest = shuffled(loaded.toSpliced(index, 1));
        return { tracks: [current, ...queueEntries(rest)], index: 0, suggested: null };
      }
    } else if (!initial.every((track, i) => track.videoId === loaded[i]?.videoId && track.setVideoId === loaded[i]?.setVideoId)) {
      const index = matches(loaded[startIndex]) ? startIndex : loaded.findIndex(matches);
      if (index !== -1) {
        const tracks = queueEntries(loaded);
        tracks[index] = current;
        return { tracks, index, suggested: null };
      }
    }
  }
  // 사용자가 이동·정렬·삭제한 뒤에는 새 곡만 추가한다.
  return withAppended(queue, shuffle ? shuffled(loaded) : loaded, true, initial);
}

/** 그 곡을 뺀다. 지금 곡은 빼지 않는다. 자동 재생 곡이면 거기서 빼고, 뺀 곡으로 적어 둔다. */
export function withoutTrack(queue: Queue, videoId: string, entry?: Track): Queue {
  const at = entry ? queueIndexOf(queue.tracks, entry) : queue.tracks.findIndex((candidate) => candidate.videoId === videoId);
  if (at === -1) {
    const { suggested } = queue;
    if (!suggested?.tracks.some((candidate) => entry ? candidate === entry : candidate.videoId === videoId)) return queue;
    const tracks = suggested.tracks.filter((candidate) => candidate.videoId !== videoId);
    return { ...queue, suggested: { ...suggested, tracks, dropped: [...suggested.dropped, videoId] } };
  }
  if (at === queue.index) return queue;
  return { ...queue, tracks: queue.tracks.toSpliced(at, 1), index: at < queue.index ? queue.index - 1 : queue.index };
}

/** from번째 곡을 to번째 자리로 옮긴다. 지금 곡은 옮겨도 지금 곡이다. */
export function withMoved(queue: Queue, from: number, to: number): Queue {
  if (from === to || !queue.tracks[from] || !queue.tracks[to]) return queue;
  const tracks = moved(queue.tracks, from, to);
  let index = queue.index;
  if (index === from) index = to;
  else if (from < index && index <= to) index--;
  else if (to <= index && index < from) index++;
  return { ...queue, tracks, index };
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
  const at = queue.tracks[queue.index]?.videoId === info.videoId
    ? queue.index
    : queue.tracks.findIndex((candidate) => candidate.videoId === info.videoId);
  const known = queue.tracks[at];
  if (!known) return queue;
  const durationSec =
    info.durationSec !== null && Number.isFinite(info.durationSec) && info.durationSec > 0
      ? info.durationSec
      : known.durationSec;
  const artTrack = info.artTrack ?? known.artTrack;
  if (known.title === info.title && known.artist === info.artist && known.durationSec === durationSec && known.artTrack === artTrack) {
    return queue;
  }
  const updated = { ...known, ...info, durationSec, artTrack };
  entryIds.set(updated, queueEntryId(known));
  return { ...queue, tracks: queue.tracks.with(at, updated) };
}

/** 목록 뒤에 이어질 자동 재생 곡: 받아 둔 곡 가운데 목록·제외 목록에 없는 것. (tracks, suggested) 참조 쌍으로 메모이즈한다. */
export function upcomingOf(queue: Queue): readonly Track[] {
  const { suggested } = queue;
  if (!suggested || suggested.tracks.length === 0) return EMPTY_TRACKS;
  let bySuggested = upcomingCache.get(queue.tracks);
  const cached = bySuggested?.get(suggested);
  if (cached) return cached;

  const excluded = new Set<string>(suggested.dropped);
  for (const track of queue.tracks) excluded.add(track.videoId);
  let hasOverlap = false;
  for (const track of suggested.tracks) {
    if (excluded.has(track.videoId)) {
      hasOverlap = true;
      break;
    }
  }
  const result = hasOverlap ? suggested.tracks.filter((track) => !excluded.has(track.videoId)) : suggested.tracks;
  if (!bySuggested) {
    bySuggested = new WeakMap();
    upcomingCache.set(queue.tracks, bySuggested);
  }
  bySuggested.set(suggested, result);
  return result;
}

/**
 * 자동 재생 곡 가운데 그 곡까지를 목록 뒤로 옮기고 그 곡을 지금 곡으로 삼는다(그 앞의 자동 재생 곡은 지나간 곡이 된다).
 * 남은 자동 재생 곡은 옮긴 곡에 이어 그대로 남고, 다 옮겼으면 새로 받도록 비우되 사용자가 뺀 곡(dropped) 기록은 유지한다.
 */
export function withUpcoming(queue: Queue, videoId: string): Queue {
  const { suggested } = queue;
  const upcoming = upcomingOf(queue);
  const at = upcoming.findIndex((track) => track.videoId === videoId);
  if (!suggested || at === -1) return queue;
  const rest = upcoming.slice(at + 1);
  let nextSuggested: Suggested | null;
  if (rest.length > 0) {
    nextSuggested = { ...suggested, seed: videoId, tracks: rest };
  } else if (suggested.dropped.length > 0) {
    const fallbackSeed = suggested.seed !== videoId ? suggested.seed : (queue.tracks.at(-1)?.videoId ?? suggested.seed);
    nextSuggested = { ...suggested, seed: fallbackSeed, tracks: EMPTY_TRACKS, extendedFrom: null };
  } else {
    nextSuggested = null;
  }
  return {
    tracks: [...queue.tracks, ...upcoming.slice(0, at + 1)],
    index: queue.tracks.length + at,
    suggested: nextSuggested,
  };
}

function normalizeLimit(limit: number): number {
  return Number.isFinite(limit) && limit > 0 ? Math.floor(limit) : 0;
}

/**
 * 목록의 마지막 곡(seed)에 이어 받은 곡으로 자동 재생 곡을 새로 둔다. 목록에 있거나 자동 재생에서 뺀 곡은 넣지 않고, 앞에서부터 limit곡까지.
 * 받는 사이에 마지막 곡이 바뀌었으면 그대로 둔다(바뀐 마지막 곡으로 다시 묻는다).
 */
export function withSuggested(queue: Queue, seed: string, tracks: readonly Track[], limit: number): Queue {
  if (queue.tracks.at(-1)?.videoId !== seed) return queue;
  const cap = normalizeLimit(limit);
  const dropped = queue.suggested?.dropped ?? [];
  const known = new Set<string>(dropped);
  for (const track of queue.tracks) known.add(track.videoId);
  const fresh: Track[] = [];
  for (const track of tracks) {
    if (fresh.length >= cap) break;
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
  const cap = normalizeLimit(limit);
  const remaining = Math.max(0, cap - upcoming.length);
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

/**
 * 자동 재생 곡을 물을 곡. 마지막 곡이 바뀌었으면 그 곡으로 새로 받고(extend: false), 자동 재생 곡이 limit곡보다 줄었으면
 * 그 끝 곡에 이어 더 받는다(extend: true). 그 끝 곡으로 이미 물었으면(더 줄 곡이 없었다) 묻지 않는다.
 */
export function askFor(
  queue: Queue,
  upcoming: readonly Track[],
  limit = UP_NEXT_TRACKS,
): { from: string; extend: boolean } | null {
  const lastId = queue.tracks.at(-1)?.videoId;
  if (!lastId) return null;
  const { suggested } = queue;
  if (suggested?.seed !== lastId) return { from: lastId, extend: false };
  const tail = upcoming.at(-1)?.videoId;
  if (!tail || upcoming.length >= limit || suggested.extendedFrom === tail) return null;
  return { from: tail, extend: true };
}

/**
 * 자연 종료 시 크로스페이드로 이어질 다음 곡 ID를 계산한다.
 * 한 곡 반복(`repeat === "one"`) 중에는 크로스페이드하지 않는다.
 */
export function selectNextCrossfadeVideoId(
  queue: Queue,
  repeat: RepeatMode,
  upNext: boolean,
  upcoming: readonly Track[],
): string | null {
  if (repeat === "one" || queue.index < 0) return null;
  const currentId = queue.tracks[queue.index]?.videoId ?? null;
  let candidate: string | null = null;
  if (queue.tracks[queue.index + 1]) {
    candidate = queue.tracks[queue.index + 1].videoId;
  } else if (repeat === "all" && queue.tracks.length > 1) {
    candidate = queue.tracks[0].videoId;
  } else if (upNext && upcoming[0]) {
    candidate = upcoming[0].videoId;
  }
  return candidate && candidate !== currentId ? candidate : null;
}

function parseSuggested(value: unknown): Suggested | null {
  if (typeof value !== "object" || value === null) return null;
  const { seed, tracks, extendedFrom, dropped } = value as Record<string, unknown>;
  if (typeof seed !== "string" || !isVideoId(seed)) return null;
  const droppedList = Array.isArray(dropped)
    ? Array.from(new Set(dropped.filter((id): id is string => typeof id === "string" && isVideoId(id))))
    : [];
  const droppedSet = new Set(droppedList);
  const parsedTracks = parseTracks(tracks);
  return {
    seed,
    tracks: droppedSet.size > 0 ? parsedTracks.filter((track) => !droppedSet.has(track.videoId)) : parsedTracks,
    extendedFrom: typeof extendedFrom === "string" && isVideoId(extendedFrom) ? extendedFrom : null,
    dropped: droppedList,
  };
}

/** 저장해 둔 재생목록. 없거나 깨졌으면 null이다. 앞선 깨진 항목이 걸러져도 원래 선택했던 곡의 위치를 유지한다. */
export function readStoredQueue(): RestoredQueue | null {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(QUEUE_STORAGE_KEY) ?? "null");
    if (typeof parsed !== "object" || parsed === null) return null;
    const { tracks: storedTracks, index, suggested, pending } = parsed as Record<string, unknown>;
    if (!Array.isArray(storedTracks) || typeof index !== "number" || !Number.isInteger(index) || index < 0 || index >= storedTracks.length) {
      return null;
    }
    const tracks = parseTracks(storedTracks, true);
    let mappedIndex = index;
    if (tracks.length !== storedTracks.length) {
      if (!parseTracks([storedTracks[index]]).length) return null;
      mappedIndex = parseTracks(storedTracks.slice(0, index), true).length;
    }
    const queue = { tracks, index: mappedIndex, suggested: parseSuggested(suggested) };
    if (!Array.isArray(pending)) return queue;
    const jobs: QueueContinuation[] = [];
    for (const saved of pending) {
      if (!saved || typeof saved !== "object") continue;
      const { kind, id, shuffle, removed } = saved as Record<string, unknown>;
      if ((kind !== "album" && kind !== "playlist") || typeof id !== "string" || !MUSIC_ID.test(id)) continue;
      const deleted = parseTracks(removed, true);
      jobs.push({
        source: { kind, id, shuffle: shuffle === true },
        initial: deleted.length ? [...tracks, ...deleted] : tracks,
      });
    }
    return jobs.length ? { ...queue, pending: jobs } : queue;
  } catch {
    return null;
  }
}

export function storeQueue(queue: Queue, loads?: Iterable<QueueContinuation>): void {
  try {
    // 중단된 이어받기는 재시도할 수 있게 남긴다. 목록 전체가 아니라 지운 줄만 따로 적는다.
    const { tracks, index, suggested } = queue;
    const pending = loads && Array.from(loads, ({ source, initial }) => ({
      ...source, removed: removedEntries(tracks, initial),
    }));
    const serialized = JSON.stringify(pending?.length
      ? { tracks, index, suggested: null, pending }
      : { tracks, index, suggested });
    if (serialized === lastStoredQueueJson) return;
    localStorage.setItem(QUEUE_STORAGE_KEY, serialized);
    lastStoredQueueJson = serialized;
  } catch {
    // 저장소에 못 쓰면(용량 초과 등) 앱을 끄면 목록이 사라진다.
  }
}
