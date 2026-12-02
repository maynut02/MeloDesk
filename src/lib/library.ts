import { useSyncExternalStore } from "react";
import { api, apiErrorMessage } from "./api";
import type { EditablePlaylist, MoveTarget, MusicCollection, PlaylistPrivacy } from "./music";
import type { Track } from "./song";
import { showToast } from "./toast";

/**
 * 연결한 YouTube Music 계정의 좋아요·싫어요, 보관함, 플레이리스트를 화면에서 다루는 곳. 앱의 하트와 "플레이리스트에 담기", "보관함에 저장"은 계정에 그대로 적힌다.
 * 좋아요 표시한 곡은 처음 쓸 때 한 번 받아 두고 누르는 대로 고쳐, 하트가 요청을 기다리지 않고 바뀐다.
 * 계정의 것을 고칠 때마다 revision이 올라, 보관함과 플레이리스트 화면이 새로 받는다(useLoaded의 revision).
 */

const likeListeners = new Set<() => void>();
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
/** 좋아요 요청이 가 있는 곡. 답이 오기 전에 또 누른 것은 받지 않는다. */
const likeBusy = new Set<string>();
let started = false;

function emit(targets: ReadonlySet<() => void>): void {
  for (const listener of targets) listener();
}

function sameStringSet(a: ReadonlySet<string>, b: ReadonlySet<string>): boolean {
  if (a.size !== b.size) return false;
  for (const id of a) {
    if (!b.has(id)) return false;
  }
  return true;
}

function rebuildLikes(): void {
  const next = new Set(loaded);
  for (const [videoId, value] of toggled) {
    if (value) next.add(videoId);
    else next.delete(videoId);
  }
  if (sameStringSet(liked, next)) return;
  liked = next;
  emit(likeListeners);
}

function applyLikeToggle(videoId: string, value: boolean): void {
  toggled.set(videoId, value);
  if (value) {
    if (liked.has(videoId)) return;
    liked.add(videoId);
  } else {
    if (!liked.has(videoId)) return;
    liked.delete(videoId);
  }
  emit(likeListeners);
}

function loadLikes(): void {
  const account = epoch;
  api.likedIds().then(
    (ids) => {
      if (account !== epoch) return;
      loaded = new Set(ids);
      rebuildLikes();
    },
    // 계정을 연결하지 않았거나 받지 못했다. 하트는 빈 채로 둔다.
    () => {},
  );
}

function ensureStarted(): void {
  if (started) return;
  started = true;
  loadLikes();
  // 계정을 연결하거나 해제하면 다른 계정의 보관함이다.
  api.onAccountChange(() => {
    epoch += 1;
    loaded.clear();
    toggled.clear();
    const hadLikes = liked.size > 0;
    liked.clear();
    emit(epochListeners);
    if (hadLikes) emit(likeListeners);
    changed();
    loadLikes();
  });
}

function subscribeLikes(listener: () => void): () => void {
  ensureStarted();
  likeListeners.add(listener);
  return () => {
    likeListeners.delete(listener);
  };
}

function subscribeRevision(listener: () => void): () => void {
  ensureStarted();
  revisionListeners.add(listener);
  return () => {
    revisionListeners.delete(listener);
  };
}

function subscribeEpoch(listener: () => void): () => void {
  ensureStarted();
  epochListeners.add(listener);
  return () => {
    epochListeners.delete(listener);
  };
}

function getRevision(): number {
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

/** 그 곡에 좋아요를 눌렀는지. 이 곡의 boolean 스냅샷만 구독해 다른 곡을 좋아요해도 다시 그리지 않는다. */
export function useLiked(videoId: string): boolean {
  return useSyncExternalStore(subscribeLikes, () => liked.has(videoId));
}

/** 계정의 좋아요·플레이리스트를 고친 횟수. 값이 달라지면 보관함과 플레이리스트 화면을 새로 받는다. */
export function useLibraryRevision(): number {
  return useSyncExternalStore(subscribeRevision, getRevision);
}

/** 계정을 연결하거나 해제한 횟수. 값이 달라지면 앞 계정에서 받아 둔 화면을 버린다. */
export function useAccountEpoch(): number {
  return useSyncExternalStore(subscribeEpoch, getEpoch);
}

/** 좋아요를 켜거나 끈다. 하트는 바로 바뀌고, 계정에 적지 못했으면 되돌린 뒤 알린다. */
export function toggleLike(track: Track): void {
  const { videoId } = track;
  if (likeBusy.has(videoId)) return;
  const next = !liked.has(videoId);
  const account = epoch;
  likeBusy.add(videoId);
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
        applyLikeToggle(videoId, !next);
        showToast(apiErrorMessage(error, "좋아요를 변경하지 못했습니다."));
      },
    )
    .finally(() => likeBusy.delete(videoId));
}

/** 앞서 보낸 플레이리스트 요청. 줄을 잇달아 옮기면 뒤의 것이 먼저 닿아 순서가 어긋날 수 있어, 하나가 끝난 뒤에 다음을 보낸다. */
let lastEdit: Promise<unknown> = Promise.resolve();

/** 계정의 플레이리스트를 고치는 요청 하나. 실패하면 알리고 null을, 되면 답을 `value`에 담아 돌려준다(답이 없는 요청도 있다). */
async function edit<T>(run: () => Promise<T>, fallback: string): Promise<{ value: T } | null> {
  const account = epoch;
  const request = lastEdit.then(() => {
    // 앞의 요청을 기다리는 사이 계정이 바뀌었으면 다른 계정에 적게 되므로 보내지 않는다.
    if (account !== epoch) throw new Error("계정이 바뀌었습니다.");
    return run();
  });
  lastEdit = request.catch(() => undefined);
  try {
    const value = await request;
    changed();
    return { value };
  } catch (error) {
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
  return (await edit(() => api.removeFromPlaylist(id, track.videoId), "곡을 삭제하지 못했습니다.")) !== null;
}

export async function movePlaylistTrack(id: string, videoId: string, target: MoveTarget): Promise<boolean> {
  return (await edit(() => api.movePlaylistTrack(id, videoId, target), "순서를 바꾸지 못했습니다.")) !== null;
}

/** 싫어요를 켜거나 끈다. 켜면 YouTube가 그 곡의 좋아요를 거두므로 하트도 비운다. 계정에 적었는지를 돌려준다. */
export async function setDisliked(track: Track, disliked: boolean): Promise<boolean> {
  const { videoId } = track;
  // 좋아요와 싫어요는 YouTube에서 같은 상태를 고친다. 같은 곡의 요청이 뒤섞이지 않게 하트와 같은 잠금을 쓴다.
  if (likeBusy.has(videoId)) return false;
  likeBusy.add(videoId);
  const done = await edit(() => api.setDisliked(videoId, disliked), "싫어요를 변경하지 못했습니다.")
    .finally(() => likeBusy.delete(videoId));
  if (done === null) return false;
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

/** 앨범·플레이리스트의 곡들과 보관함 저장 여부. 들어가지 않고 바로 재생하거나 메뉴를 열 때 받는다. 받지 못하면 알리고 null을 돌려준다. */
export async function loadCollection(kind: MusicCollection["kind"], id: string): Promise<MusicCollection | null> {
  try {
    return await (kind === "album" ? api.album(id) : api.playlist(id));
  } catch (error) {
    showToast(apiErrorMessage(error, kind === "album" ? "앨범을 불러올 수 없습니다." : "플레이리스트를 불러올 수 없습니다."));
    return null;
  }
}
