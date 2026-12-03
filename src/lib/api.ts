import {
  type AccountStatus,
  type AirPlayState,
  type Channel,
  type LyricsSearch,
  type Requests,
  type UpdateProgress,
} from "./bridge";
import "./bridge";
import type { MoveTarget, MusicCollection, PlaylistPrivacy } from "./music";
import type { PlayerKey, PlayerState } from "./player";
import type { AudioQuality, EqBands } from "./settings";
import type { SaveLyricsRequest } from "./song";

/** 백엔드가 거절한 요청. message는 화면에 그대로 보일 말이다. */
class ApiError extends Error {}

/** 요청 실패 시 백엔드가 돌려준 안내 문구가 있으면 그대로 쓰고, 없으면 기본 문구를 돌려준다. */
export function apiErrorMessage(error: unknown, fallback: string): string {
  return error instanceof ApiError ? error.message : fallback;
}

/** 같은 인자로 동시에 여러 번 들어온 읽기 요청은 하나의 IPC로 합친다(완료되면 즉시 비워 낡은 값을 남기지 않는다). */
const inFlightReads = new Map<string, Promise<unknown>>();

async function call<K extends Channel>(channel: K, ...args: Parameters<Requests[K]>): Promise<ReturnType<Requests[K]>> {
  const result = await window.bridge.invoke(channel, ...args);
  if (!result.ok) throw new ApiError(result.error);
  return result.value;
}

function callRead<K extends Channel>(channel: K, ...args: Parameters<Requests[K]>): Promise<ReturnType<Requests[K]>> {
  const key = args.length === 0 ? channel : `${channel}\0${JSON.stringify(args)}`;
  const existing = inFlightReads.get(key);
  if (existing) return existing as Promise<ReturnType<Requests[K]>>;
  const promise = call(channel, ...args).finally(() => {
    if (inFlightReads.get(key) === promise) inFlightReads.delete(key);
  });
  inFlightReads.set(key, promise);
  return promise;
}

function callMutate<K extends Channel>(channel: K, ...args: Parameters<Requests[K]>): Promise<ReturnType<Requests[K]>> {
  inFlightReads.clear();
  return call(channel, ...args);
}

/** 화면이 백엔드에 시키는 일. 요청마다 무엇을 하는지는 lib/bridge의 Requests에 적혀 있다. */
export const api = {
  searchSongs: (query: string, offset: number, limit: number) => callRead("songs:search", query, offset, limit),
  song: (videoId: string) => callRead("songs:get", videoId),
  songPreview: (videoId: string) => callRead("songs:preview", videoId),
  songsWithLyrics: (limit: number) => callRead("songs:withLyrics", limit),
  searchLyrics: (search: LyricsSearch) => callRead("lyrics:search", search),
  saveLyrics: (videoId: string, request: SaveLyricsRequest) => callMutate("lyrics:save", videoId, request),
  deleteLyrics: (videoId: string) => callMutate("lyrics:delete", videoId),
  shiftLyrics: (videoId: string, deltaMs: number) => callMutate("lyrics:shift", videoId, deltaMs),
  saveTranslations: (videoId: string, translations: string[]) => callMutate("lyrics:translate", videoId, translations),
  lyricsHistory: (videoId: string) => callRead("lyrics:history", videoId),
  restoreLyrics: (videoId: string, historyId: number) => callMutate("lyrics:restore", videoId, historyId),
  musicHome: (params?: string) => callRead("music:home", params),
  musicHomeMore: (continuation: string) => callRead("music:homeMore", continuation),
  refreshMusic: () => callMutate("music:refresh"),
  searchSuggestions: (query: string) => callRead("music:suggestions", query),
  musicHistory: () => callRead("music:history"),
  trackMenu: (videoId: string) => callRead("music:trackMenu", videoId),
  searchMusic: (query: string) => callRead("music:search", query),
  album: (id: string) => callRead("music:album", id),
  playlist: (id: string) => callRead("music:playlist", id),
  artist: (id: string) => callRead("music:artist", id),
  browse: (id: string, params: string) => callRead("music:browse", id, params),
  upNext: (videoId: string) => callRead("music:upNext", videoId),
  related: (videoId: string) => callRead("music:related", videoId),
  radio: (playlistId: string, params?: string) => callRead("music:radio", playlistId, params),
  library: () => callRead("library:get"),
  likedIds: () => callRead("library:likedIds"),
  setLiked: (videoId: string, liked: boolean) => callMutate("library:setLiked", videoId, liked),
  setDisliked: (videoId: string, disliked: boolean) => callMutate("library:setDisliked", videoId, disliked),
  setSaved: (kind: MusicCollection["kind"], id: string, saved: boolean) => callMutate("library:setSaved", kind, id, saved),
  setSubscribed: (channelId: string, subscribed: boolean) => callMutate("library:setSubscribed", channelId, subscribed),
  sendFeedback: (token: string) => callMutate("library:sendFeedback", token),
  editablePlaylists: (videoId: string) => callRead("library:editablePlaylists", videoId),
  createPlaylist: (name: string, videoIds: string[], privacy?: PlaylistPrivacy, description?: string) =>
    callMutate("library:createPlaylist", name, videoIds, privacy, description),
  renamePlaylist: (id: string, name: string) => callMutate("library:renamePlaylist", id, name),
  updatePlaylist: (id: string, patch: { name?: string; description?: string; privacy?: PlaylistPrivacy }) =>
    callMutate("library:updatePlaylist", id, patch),
  deletePlaylist: (id: string) => callMutate("library:deletePlaylist", id),
  addToPlaylist: (id: string, videoId: string, allowDuplicate?: boolean) =>
    callMutate("library:addToPlaylist", id, videoId, allowDuplicate),
  removeFromPlaylist: (id: string, videoId: string) => callMutate("library:removeFromPlaylist", id, videoId),
  movePlaylistTrack: (id: string, videoId: string, target: MoveTarget) => callMutate("library:movePlaylistTrack", id, videoId, target),
  playerState: () => call("player:state"),
  loadTrack: (videoId: string, autoplay: boolean, startMs?: number) => call("player:load", videoId, autoplay, startMs),
  play: () => call("player:play"),
  pause: () => call("player:pause"),
  seek: (ms: number) => call("player:seek", ms),
  setVolume: (volume: number) => call("player:setVolume", volume),
  setMuted: (muted: boolean) => call("player:setMuted", muted),
  setQuality: (quality: AudioQuality) => call("player:setQuality", quality),
  setCrossfade: (seconds: number) => call("player:setCrossfade", seconds),
  setNext: (videoId: string | null) => call("player:setNext", videoId),
  setNormalize: (enabled: boolean) => call("player:setNormalize", enabled),
  setEq: (bands: EqBands) => call("player:setEq", bands),
  triggerPlayerKey: (key: PlayerKey) => call("player:triggerKey", key),
  jumpToTrack: (videoId: string) => call("player:jumpTo", videoId),
  airplayState: () => call("airplay:state"),
  refreshAirPlay: () => call("airplay:refresh"),
  connectAirPlay: (speakerId: string) => call("airplay:connect", speakerId),
  disconnectAirPlay: () => call("airplay:disconnect"),
  setAirPlayLatency: (latencyMs: number) => call("airplay:setLatency", latencyMs),
  onPlayerState: (handler: (state: PlayerState) => void) => window.bridge.onPlayerState(handler),
  onPlayerKey: (handler: (key: PlayerKey) => void) => window.bridge.onPlayerKey(handler),
  onPlayerJumpTo: (handler: (videoId: string) => void) => window.bridge.onPlayerJumpTo(handler),
  onPlayerCrossfaded: (handler: (videoId: string) => void) => window.bridge.onPlayerCrossfaded(handler),
  onAirPlayState: (handler: (state: AirPlayState) => void) => window.bridge.onAirPlayState(handler),
  accountStatus: () => callRead("account:status"),
  openLogin: () => callMutate("account:login"),
  disconnectAccount: () => callMutate("account:disconnect"),
  onAccountChange: (handler: (status: AccountStatus) => void) =>
    window.bridge.onAccountChange((status) => {
      inFlightReads.clear();
      handler(status);
    }),
  minimizeWindow: () => call("window:minimize"),
  toggleMaximizeWindow: () => call("window:toggleMaximize"),
  closeWindow: () => call("window:close"),
  windowMaximized: () => call("window:isMaximized"),
  onWindowMaximize: (handler: (maximized: boolean) => void) => window.bridge.onWindowMaximize(handler),
  setWindowMiniMode: (enabled: boolean) => call("window:setMiniMode", enabled),
  windowMiniMode: () => call("window:isMiniMode"),
  onWindowMiniMode: (handler: (mini: boolean) => void) => window.bridge.onWindowMiniMode(handler),
  appInfo: () => callRead("app:info"),
  openExternal: (url: string) => call("app:openExternal", url),
  checkUpdate: () => call("app:checkUpdate"),
  installUpdate: () => call("app:installUpdate"),
  onUpdateProgress: (handler: (progress: UpdateProgress) => void) => window.bridge.onUpdateProgress(handler),
};
