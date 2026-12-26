import { useCallback, useSyncExternalStore } from "react";
import { getAccountStatus } from "./account";
import { api, apiErrorMessage } from "./api";
import {
  MAX_NEW_PLAYLIST_TRACKS, PLAYLIST_LIMIT_MESSAGE,
  type EditablePlaylist, type MoveTarget, type MusicCollection, type PlaylistPrivacy,
} from "./music";
import type { Track } from "./song";
import { showToast } from "./toast";

/**
 * 연결한 YouTube Music 계정의 좋아요·싫어요, 보관함, 플레이리스트를 화면에서 다루는 곳. 앱의 하트와 "플레이리스트에 담기", "보관함에 저장"은 계정에 그대로 적힌다.
 * 좋아요 표시한 곡은 처음 쓸 때 한 번 받아 두고 누르는 대로 고쳐, 하트가 요청을 기다리지 않고 바뀐다.
 * 계정의 것을 고칠 때마다 revision이 올라, 보관함과 플레이리스트 화면이 새로 받는다(useLoaded의 revision).
 */

const likeListeners = new Map<string, Set<() => void>>();
const revisionListeners = new Set<() => void>();
const epochListeners = new Set<() => void>();
/** 계정에서 받은 좋아요 표시한 곡 */
let loaded = new Set<string>();
/**
 * 이 앱에서 켜거나 끈 좋아요. 받은 목록 위에 덮는다: 받는 사이에 눌렀거나 받은 것이 누르기 전의 목록이어도 누른 대로 보인다.
 */
const toggled = new Map<string, boolean>();
/** 화면에 보이는 좋아요(loaded에 toggled를 덮은 것) */
let liked = new Set<string>();
let revision = 0;
/** 계정을 연결하거나 해제한 횟수. 앞 계정에 보낸 요청의 답은 버리고, 기다리던 요청은 보내지 않는다. */
let epoch = 0;
/** 좋아요/싫어요 요청이 가 있는 곡(videoId -> 요청 시점의 epoch). 계정 전환 시 즉시 비워 새 계정 조작을 막지 않는다. */
const likeBusy = new Map<string, number>();
let accountListenerStarted = false;
let likesLoadedEpoch = -1;
let likesInFlightEpoch = -1;

function emit(targets: ReadonlySet<() => void>): void {
  for (const listener of targets) listener();
}

function notifyLikeKey(videoId: string): void {
  const targets = likeListeners.get(videoId);
  if (!targets) return;
  for (const listener of targets) listener();
}

function notifyLikeKeys(videoIds: Iterable<string>): void {
  if (likeListeners.size === 0) return;
  for (const videoId of videoIds) notifyLikeKey(videoId);
}

function rebuildLikes(): void {
  const next = new Set(loaded);
  for (const [videoId, value] of toggled) {
    if (value) next.add(videoId);
    else next.delete(videoId);
  }
  const prev = liked;
  if (prev.size === next.size) {
    let same = true;
    for (const id of prev) {
      if (!next.has(id)) {
        same = false;
        break;
      }
    }
    if (same) return;
  }
  liked = next;
  if (likeListeners.size === 0) return;
  for (const [videoId, targets] of likeListeners) {
    if (prev.has(videoId) !== next.has(videoId)) {
      for (const listener of targets) listener();
    }
  }
}

function recomputeLikeKey(videoId: string): void {
  const shouldBeLiked = toggled.has(videoId) ? toggled.get(videoId) === true : loaded.has(videoId);
  const wasLiked = liked.has(videoId);
  if (shouldBeLiked === wasLiked) return;
  if (shouldBeLiked) liked.add(videoId);
  else liked.delete(videoId);
  notifyLikeKey(videoId);
}

function applyLikeToggle(videoId: string, value: boolean): void {
  toggled.set(videoId, value);
  recomputeLikeKey(videoId);
}

function loadLikes(): void {
  if (getAccountStatus()?.connected === false) return;
  const account = epoch;
  if (likesLoadedEpoch === account || likesInFlightEpoch === account) return;
  likesInFlightEpoch = account;
  api.likedIds().then(
    (ids) => {
      if (likesInFlightEpoch === account) likesInFlightEpoch = -1;
      if (account !== epoch) return;
      likesLoadedEpoch = account;
      loaded = new Set(ids);
      rebuildLikes();
    },
    // 계정을 연결하지 않았거나 받지 못했다. 하트는 빈 채로 둔다.
    () => {
      if (likesInFlightEpoch === account) likesInFlightEpoch = -1;
    },
  );
}

function ensureAccountListener(): void {
  if (accountListenerStarted) return;
  accountListenerStarted = true;
  // 연결 상태나 계정 식별자가 실제로 바뀌었을 때만 epoch를 올려 프로필 정보 갱신만으로 화면이 재마운트되지 않게 한다.
  api.onAccountSessionChange((status) => {
    epoch += 1;
    likesLoadedEpoch = -1;
    likesInFlightEpoch = -1;
    likeBusy.clear();
    loaded.clear();
    toggled.clear();
    const prevLiked = liked;
    liked = new Set();
    emit(epochListeners);
    if (prevLiked.size > 0) notifyLikeKeys(prevLiked);
    changed();
    if (status.connected && likeListeners.size > 0) loadLikes();
  });
}

function subscribeLikeKey(videoId: string, listener: () => void): () => void {
  ensureAccountListener();
  loadLikes();
  let targets = likeListeners.get(videoId);
  if (!targets) {
    targets = new Set();
    likeListeners.set(videoId, targets);
  }
  targets.add(listener);
  return () => {
    const currentTargets = likeListeners.get(videoId);
    if (!currentTargets) return;
    currentTargets.delete(listener);
    if (currentTargets.size === 0) likeListeners.delete(videoId);
  };
}

function subscribeRevision(listener: () => void): () => void {
  ensureAccountListener();
  revisionListeners.add(listener);
  return () => {
    revisionListeners.delete(listener);
  };
}

function subscribeEpoch(listener: () => void): () => void {
  ensureAccountListener();
  epochListeners.add(listener);
  return () => {
    epochListeners.delete(listener);
  };
}

export function getLibraryRevision(): number {
  return revision;
}

function getEpoch(): number {
  return epoch;
}

/** 계정의 것이 바뀌었다. 보관함과 플레이리스트 화면이 새로 받게 한다. */
function changed(): void {
  revision += 1;
  emit(revisionListeners);
}

/** 그 곡에 좋아요를 눌렀는지. videoId별 키 구독으로 해당 곡의 하트만 다시 그린다. */
export function useLiked(videoId: string): boolean {
  const subscribe = useCallback((listener: () => void) => subscribeLikeKey(videoId, listener), [videoId]);
  return useSyncExternalStore(subscribe, () => liked.has(videoId));
}

/** 계정의 좋아요·플레이리스트를 고친 횟수. 값이 달라지면 보관함과 플레이리스트 화면을 새로 받는다. */
export function useLibraryRevision(): number {
  return useSyncExternalStore(subscribeRevision, getLibraryRevision);
}

/** 계정을 연결하거나 해제한 횟수. 값이 달라지면 앞 계정에서 받아 둔 화면을 버린다. */
export function useAccountEpoch(): number {
  return useSyncExternalStore(subscribeEpoch, getEpoch);
}

/** 좋아요를 켜거나 끈다. 하트는 바로 바뀌고, 계정에 적지 못했으면 되돌린 뒤 알린다. */
export function toggleLike(track: Track): void {
  ensureAccountListener();
  const { videoId } = track;
  const account = epoch;
  if (likeBusy.get(videoId) === account) return;
  const hadPriorToggle = toggled.has(videoId);
  const priorToggle = toggled.get(videoId);
  const next = !liked.has(videoId);
  likeBusy.set(videoId, account);
  applyLikeToggle(videoId, next);
  api
    .setLiked(videoId, next)
    .then(
      () => {
        if (account !== epoch) return;
        showToast(next ? "좋아요 표시한 음악에 추가되었습니다" : "좋아요 표시한 음악에서 삭제되었습니다");
        changed();
      },
      (error: unknown) => {
        if (account !== epoch) return;
        if (hadPriorToggle && priorToggle !== undefined) toggled.set(videoId, priorToggle);
        else toggled.delete(videoId);
        recomputeLikeKey(videoId);
        showToast(apiErrorMessage(error, "좋아요를 변경하지 못했습니다."));
      },
    )
    .finally(() => {
      if (likeBusy.get(videoId) === account) likeBusy.delete(videoId);
    });
}

/** 앞서 보낸 플레이리스트 요청. 줄을 잇달아 옮기면 뒤의 것이 먼저 닿아 순서가 어긋날 수 있어, 하나가 끝난 뒤에 다음을 보낸다. */
let lastEdit: Promise<unknown> = Promise.resolve();

/** 계정의 플레이리스트를 고치는 요청 하나. 실패하면 알리고 null을, 되면 답을 `value`에 담아 돌려준다(답이 없는 요청도 있다). */
async function edit<T>(run: () => Promise<T>, fallback: string): Promise<{ value: T } | null> {
  ensureAccountListener();
  const account = epoch;
  const request = lastEdit.then(() => {
    // 앞의 요청을 기다리는 사이 계정이 바뀌었으면 다른 계정에 적게 되므로 보내지 않는다.
    if (account !== epoch) throw new Error("계정이 바뀌었습니다.");
    return run();
  });
  lastEdit = request.catch(() => undefined);
  try {
    const value = await request;
    if (account !== epoch) return null;
    changed();
    return { value };
  } catch (error) {
    if (account !== epoch) return null;
    showToast(apiErrorMessage(error, fallback));
    return null;
  }
}

/** 곡들을 담은 새 플레이리스트를 계정에 만든다. 만들었으면 그 플레이리스트를 돌려준다. */
export async function createPlaylist(
  name: string,
  tracks: readonly Track[],
  privacy?: PlaylistPrivacy,
  description?: string,
): Promise<EditablePlaylist | null> {
  if (tracks.length > MAX_NEW_PLAYLIST_TRACKS) {
    showToast(PLAYLIST_LIMIT_MESSAGE);
    return null;
  }
  const videoIds = tracks.map((track) => track.videoId);
  const created = await edit(
    () => api.createPlaylist(name, videoIds, privacy, description),
    "플레이리스트를 만들지 못했습니다.",
  );
  return created?.value ?? null;
}

export async function renamePlaylist(id: string, name: string): Promise<boolean> {
  return (await edit(() => api.renamePlaylist(id, name), "이름을 바꾸지 못했습니다.")) !== null;
}

export async function updatePlaylist(
  id: string,
  patch: { name?: string; description?: string; privacy?: PlaylistPrivacy },
): Promise<boolean> {
  const done = await edit(() => api.updatePlaylist(id, patch), "플레이리스트를 수정하지 못했습니다.");
  if (done !== null) showToast("플레이리스트가 수정되었습니다");
  return done !== null;
}

export async function deletePlaylist(id: string): Promise<boolean> {
  return (await edit(() => api.deletePlaylist(id), "플레이리스트를 삭제하지 못했습니다.")) !== null;
}

export async function addToPlaylist(playlist: EditablePlaylist, track: Track, allowDuplicate = false): Promise<void> {
  const added = await edit(() => api.addToPlaylist(playlist.id, track.videoId, allowDuplicate), "곡을 담지 못했습니다.");
  if (added !== null) showToast(`‘${playlist.title}’에 담았습니다`);
}

export async function removeFromPlaylist(id: string, track: Track): Promise<boolean> {
  return (await edit(() => api.removeFromPlaylist(id, track.videoId, track.setVideoId), "곡을 삭제하지 못했습니다.")) !== null;
}

export async function movePlaylistTrack(id: string, track: Track, anchor: Track, before: boolean): Promise<boolean> {
  const target: MoveTarget = before ? { before: anchor.videoId } : { after: anchor.videoId };
  return (await edit(() => api.movePlaylistTrack(id, track.videoId, target, track.setVideoId, anchor.setVideoId), "순서를 바꾸지 못했습니다.")) !== null;
}

/** 싫어요를 켜거나 끈다. 켜면 YouTube가 그 곡의 좋아요를 거두므로 하트도 비운다. 계정에 적었는지를 돌려준다. */
export async function setDisliked(track: Track, disliked: boolean): Promise<boolean> {
  ensureAccountListener();
  const { videoId } = track;
  const account = epoch;
  // 좋아요와 싫어요는 YouTube에서 같은 상태를 고친다. 같은 곡의 요청이 뒤섞이지 않게 하트와 같은 잠금을 쓴다.
  if (likeBusy.get(videoId) === account) return false;
  likeBusy.set(videoId, account);
  const done = await edit(() => api.setDisliked(videoId, disliked), "싫어요를 변경하지 못했습니다.").finally(() => {
    if (likeBusy.get(videoId) === account) likeBusy.delete(videoId);
  });
  if (done === null || account !== epoch) return false;
  if (disliked && liked.has(videoId)) {
    applyLikeToggle(videoId, false);
  }
  showToast(disliked ? "싫어요를 표시했습니다" : "싫어요를 취소했습니다");
  return true;
}

/** 앨범이나 다른 사람의 플레이리스트를 계정 보관함에 저장하거나 뺀다. */
export async function setSaved(kind: MusicCollection["kind"], id: string, saved: boolean): Promise<boolean> {
  const done = await edit(() => api.setSaved(kind, id, saved), "보관함을 변경하지 못했습니다.");
  if (done !== null) showToast(saved ? "보관함에 저장되었습니다" : "보관함에서 삭제되었습니다");
  return done !== null;
}

/** 아티스트 채널을 구독하거나 구독 해제한다. */
export async function setSubscribed(channelId: string, subscribed: boolean): Promise<boolean> {
  const done = await edit(() => api.setSubscribed(channelId, subscribed), "구독 상태를 변경하지 못했습니다.");
  if (done !== null) showToast(subscribed ? "아티스트를 구독했습니다" : "구독이 취소되었습니다");
  return done !== null;
}

/**
 * YouTube Music 메뉴 항목 하나를 계정에 적는다(곡의 보관함 저장·삭제, 다시 듣기에 고정·해제, 기록에서 삭제).
 * `token`은 그 메뉴를 받을 때 함께 온 표다. 적었으면 `done`을 알린다.
 */
export async function sendFeedback(token: string, done: string): Promise<boolean> {
  const sent = await edit(() => api.sendFeedback(token), "변경하지 못했습니다.");
  if (sent !== null) showToast(done);
  return sent !== null;
}

/** 바로 재생은 첫 페이지부터, 셔플의 첫 곡은 전체에서 고른다. */
export async function loadCollection(kind: MusicCollection["kind"], id: string, shuffle = false): Promise<MusicCollection | null> {
  try {
    if (kind === "album") return await api.album(id);
    const page = await api.playlistPage(id, shuffle ? "all" : "first");
    if (!shuffle && page.playlistProgress && !page.tracks.length) return await api.playlistPage(id, "next");
    return page;
  } catch (error) {
    showToast(apiErrorMessage(error, kind === "album" ? "앨범을 불러올 수 없습니다." : "플레이리스트를 불러올 수 없습니다."));
    return null;
  }
}
