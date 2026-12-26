import {
  type AccountStatus,
  type AiProvider,
  type AiTranslationOptions,
  type AirPlayState,
  type Channel,
  type LyricsSearch,
  type Requests,
  type SaveAiProviderInput,
  type TestAiProviderInput,
  type TranslateLyricsInput,
  type TranslationSeed,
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

let lastAccountStatus: AccountStatus | null = null;
let accountBridge: typeof window.bridge | null = null;
let stopAccountBridge: (() => void) | null = null;
const accountListeners = new Set<(status: AccountStatus) => void>();
const accountSessionListeners = new Set<(status: AccountStatus) => void>();

/**
 * 계정 연결 상태 변화가 실제 세션(로그인·로그아웃·다른 계정 전환) 변화인지 판별한다.
 * 이미 연결된 상태에서 프로필(이메일·이름)만 처음 채워지거나 표시 이름만 갱신된 경우는 세션 변화가 아니다.
 */
export function isAccountSessionChange(prev: AccountStatus | null, next: AccountStatus): boolean {
  if (!prev) return true;
  if (prev.connected !== next.connected) return true;
  if (!next.connected) return false;
  const prevEmail = prev.email ?? null;
  const nextEmail = next.email ?? null;
  if (prevEmail !== null && nextEmail !== null) return prevEmail !== nextEmail;
  if (prevEmail === null && nextEmail !== null) return false;
  if (prevEmail !== null && nextEmail === null) return true;
  const prevName = prev.name ?? null;
  const nextName = next.name ?? null;
  if (prevName === nextName) return false;
  if (prevName === null && nextName !== null) return false;
  return true;
}

function dispatchAccountChange(status: AccountStatus): void {
  const sessionChanged = isAccountSessionChange(lastAccountStatus, status);
  lastAccountStatus = status;
  if (sessionChanged) inFlightReads.clear();
  for (const listener of accountListeners) listener(status);
  if (sessionChanged) {
    for (const listener of accountSessionListeners) listener(status);
  }
}

function ensureAccountBridge(): void {
  if (typeof window === "undefined" || !window.bridge) return;
  if (accountBridge === window.bridge) return;
  stopAccountBridge?.();
  accountBridge = window.bridge;
  lastAccountStatus = null;
  stopAccountBridge = window.bridge.onAccountChange(dispatchAccountChange);
}

function releaseAccountBridgeIfIdle(): void {
  if (accountListeners.size > 0 || accountSessionListeners.size > 0) return;
  stopAccountBridge?.();
  stopAccountBridge = null;
  accountBridge = null;
}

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

async function callMutate<K extends Channel>(channel: K, ...args: Parameters<Requests[K]>): Promise<ReturnType<Requests[K]>> {
  inFlightReads.clear();
  const result = await call(channel, ...args);
  // 저장을 기다리는 동안 시작한 조회도 저장 전 데이터를 읽었을 수 있다.
  inFlightReads.clear();
  return result;
}

function expectedVersion(version: number | null): number {
  if (version === null) throw new ApiError("가사 정보를 불러온 뒤 다시 시도해 주세요.");
  return version;
}

const lyricsSnapshot = (videoId: string) => callRead("lyrics:stored", videoId);

/** 화면이 백엔드에 시키는 일. 요청마다 무엇을 하는지는 lib/bridge의 Requests에 적혀 있다. */
export const api = {
  searchSongs: (query: string, offset: number, limit: number) => callRead("songs:search", query, offset, limit),
  song: (videoId: string) => callRead("songs:get", videoId),
  songPreview: (videoId: string) => callRead("songs:preview", videoId),
  songsWithLyrics: (limit: number, offset = 0) => callRead("songs:withLyrics", limit, offset),
  lyricsSnapshot,
  storedLyrics: async (videoId: string) => (await lyricsSnapshot(videoId)).lyrics,
  exportLyrics: (name: string, synced: boolean, text: string) => call("lyrics:export", name, synced, text),
  backupLyrics: () => call("lyrics:backup"),
  previewLyricsBackup: () => call("lyrics:previewBackup"),
  compareLyricsBackup: (token: string, videoId: string) => callRead("lyrics:compareBackup", token, videoId),
  applyLyricsBackup: (token: string, overwriteIds: string[]) => callMutate("lyrics:applyBackup", token, overwriteIds),
  cancelLyricsBackup: (token: string) => call("lyrics:cancelBackup", token),
  searchLyrics: (search: LyricsSearch) => callRead("lyrics:search", search),
  saveLyrics: (videoId: string, request: SaveLyricsRequest, version: number | null) =>
    callMutate("lyrics:save", videoId, request, expectedVersion(version)),
  deleteLyrics: (videoId: string, version: number | null) => callMutate("lyrics:delete", videoId, expectedVersion(version)),
  shiftLyrics: (videoId: string, deltaMs: number, version: number | null) =>
    callMutate("lyrics:shift", videoId, deltaMs, expectedVersion(version)),
  saveTranslations: (videoId: string, translations: string[], version: number | null, seed?: TranslationSeed) =>
    callMutate("lyrics:translate", videoId, translations, seed ?? null, expectedVersion(version)),
  lyricsHistory: (videoId: string) => callRead("lyrics:history", videoId),
  restoreLyrics: (videoId: string, historyId: number, version: number | null) =>
    callMutate("lyrics:restore", videoId, historyId, expectedVersion(version)),
  musicHome: (params?: string) => callRead("music:home", params),
  musicHomeMore: (continuation: string) => callRead("music:homeMore", continuation),
  refreshMusic: () => callMutate("music:refresh"),
  searchSuggestions: (query: string) => callRead("music:suggestions", query),
  musicHistory: () => callRead("music:history"),
  trackMenu: (videoId: string) => callRead("music:trackMenu", videoId),
  searchMusic: (query: string) => callRead("music:search", query),
  collectionInfo: (kind: MusicCollection["kind"], id: string) => callRead("music:collectionInfo", kind, id),
  album: (id: string) => callRead("music:album", id),
  playlist: (id: string) => callRead("music:playlist", id),
  playlistPage: (id: string, mode: "first" | "next" | "all" = "first", visible = 0) =>
    callRead("music:playlistPage", id, mode, visible),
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
  removeFromPlaylist: (id: string, videoId: string, entryId?: string) => callMutate("library:removeFromPlaylist", id, videoId, entryId),
  movePlaylistTrack: (id: string, videoId: string, target: MoveTarget, entryId?: string, anchorId?: string) =>
    callMutate("library:movePlaylistTrack", id, videoId, target, entryId, anchorId),
  playerState: () => call("player:state"),
  loadTrack: (videoId: string, autoplay: boolean, startMs?: number, durationMs?: number) =>
    call("player:load", videoId, autoplay, startMs, durationMs),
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
  jumpToTrack: (videoId: string, index?: number) => call("player:jumpTo", videoId, index),
  airplayState: () => call("airplay:state"),
  refreshAirPlay: () => call("airplay:refresh"),
  connectAirPlay: (speakerId: string) => call("airplay:connect", speakerId),
  disconnectAirPlay: () => call("airplay:disconnect"),
  setAirPlayLatency: (latencyMs: number) => call("airplay:setLatency", latencyMs),
  onPlayerState: (handler: (state: PlayerState) => void) => window.bridge.onPlayerState(handler),
  onPlayerKey: (handler: (key: PlayerKey) => void) => window.bridge.onPlayerKey(handler),
  onPlayerJumpTo: (handler: (videoId: string, index?: number) => void) => window.bridge.onPlayerJumpTo(handler),
  onPlayerCrossfaded: (handler: (videoId: string) => void) => window.bridge.onPlayerCrossfaded(handler),
  onAirPlayState: (handler: (state: AirPlayState) => void) => window.bridge.onAirPlayState(handler),
  accountStatus: () =>
    callRead("account:status").then((status) => {
      if (status && lastAccountStatus === null) lastAccountStatus = status;
      return status;
    }),
  openLogin: () => callMutate("account:login"),
  connectForPlayback: () => callMutate("player:connect"),
  disconnectAccount: () => callMutate("account:disconnect"),
  onAccountChange: (handler: (status: AccountStatus) => void) => {
    ensureAccountBridge();
    accountListeners.add(handler);
    return () => {
      accountListeners.delete(handler);
      releaseAccountBridgeIfIdle();
    };
  },
  /** 연결 여부나 계정 식별자가 실제로 바뀌었을 때만 알린다(프로필 정보만 채워진 알림은 제외). */
  onAccountSessionChange: (handler: (status: AccountStatus) => void) => {
    ensureAccountBridge();
    accountSessionListeners.add(handler);
    return () => {
      accountSessionListeners.delete(handler);
      releaseAccountBridgeIfIdle();
    };
  },
  minimizeWindow: () => call("window:minimize"),
  toggleMaximizeWindow: () => call("window:toggleMaximize"),
  closeWindow: () => call("window:close"),
  windowMaximized: () => call("window:isMaximized"),
  onWindowMaximize: (handler: (maximized: boolean) => void) => window.bridge.onWindowMaximize(handler),
  setWindowMiniMode: (enabled: boolean, reducedMotion?: boolean) =>
    call("window:setMiniMode", enabled, reducedMotion),
  windowMiniMode: () => call("window:isMiniMode"),
  onWindowMiniMode: (handler: (mini: boolean) => void) => window.bridge.onWindowMiniMode(handler),
  appInfo: () => callRead("app:info"),
  openExternal: (url: string) => call("app:openExternal", url),
  checkUpdate: () => call("app:checkUpdate"),
  installUpdate: () => call("app:installUpdate"),
  onUpdateProgress: (handler: (progress: UpdateProgress) => void) => window.bridge.onUpdateProgress(handler),
  aiConfig: () => callRead("ai:config"),
  saveAiProvider: (input: SaveAiProviderInput) => callMutate("ai:saveProvider", input),
  setAiSelection: (provider: AiProvider, model: string) => callMutate("ai:setSelection", provider, model),
  setAiOptions: (options: AiTranslationOptions) => callMutate("ai:setOptions", options),
  listAiModels: (provider: AiProvider) => call("ai:listModels", provider),
  testAiProvider: (input: TestAiProviderInput) => call("ai:testProvider", input),
  translateLyricsWithAi: (input: TranslateLyricsInput) => call("ai:translateLyrics", input),
  cancelAiTranslation: (requestId: string) => call("ai:cancelTranslate", requestId),
};
