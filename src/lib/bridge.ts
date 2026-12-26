import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { PlayerKey, PlayerState } from "./player";
import type { AudioQuality, EqBands } from "./settings";
import type {
  LyricLine,
  Lyrics,
  LyricsCandidate,
  LyricsHistoryEntry,
  LyricsProviderFilter,
  LyricsSource,
  SaveLyricsRequest,
  SaveLyricsResult,
  Song,
  SongPreview,
  SongSearchPage,
  Track,
} from "./song";
import type {
  EditablePlaylist,
  HistorySection,
  MoveTarget,
  MusicArtist,
  MusicBrowse,
  MusicCollection,
  MusicHome,
  MusicLibrary,
  MusicSearch,
  MusicShelf,
  PlaylistPrivacy,
  SearchSuggestions,
  TrackMenuInfo,
} from "./music";

/**
 * 프런트엔드 화면과 Rust 백엔드가 주고받는 약속. 화면은 DB·YouTube·LRCLIB를 직접 건드리지 않고 여기 적힌 요청으로만 데이터를 받는다.
 */

/** 요청의 결과. 실패하면 화면에 그대로 보일 말을 담는다. */
export type Result<T> = { ok: true; value: T } | { ok: false; error: string };

/** 통합 가사 검색 요청: 제목·아티스트(`track`, `artist`) 또는 검색어(`q`)로 LRCLIB · NetEase · QQ Music · YouTube Music 공식 싱크 가사를 찾는다. */
export type LyricsSearch = ({ track: string; artist: string } | { q: string }) & {
  provider?: LyricsProviderFilter;
  videoId?: string;
};

/** Google 계정 연결 상태. 연결된 경우 Google 이메일과 표시 이름도 함께 담는다. */
export type AccountStatus = {
  connected: boolean;
  email?: string;
  name?: string;
};

/** AirPlay 출력 연결 상태 */
export type AirPlayStatus = "disconnected" | "connecting" | "connected" | "reconnecting" | "error";

/** AirPlay 장치 유형 (mDNS TXT model/am 및 장치 이름 기반 분류) */
export type AirPlayDeviceKind =
  | "homepod-mini"
  | "homepod"
  | "apple-tv"
  | "tv"
  | "soundbar"
  | "mac"
  | "iphone"
  | "ipad"
  | "speaker";

/** 네트워크에서 발견된 AirPlay 스피커 */
export type AirPlaySpeaker = {
  id: string;
  name: string;
  address: string;
  port: number;
  model?: string | null;
  deviceKind?: AirPlayDeviceKind;
};

/** AirPlay 전체 상태 스냅샷 */
export type AirPlayState = {
  status: AirPlayStatus;
  speakers: AirPlaySpeaker[];
  activeSpeaker: AirPlaySpeaker | null;
  latencyMs: number;
  effectiveLeadMs: number | null;
  timing: string | null;
  error: string | null;
};

/** 앱 버전·저장소 링크 */
export type AppInfo = {
  version: string;
  repositoryUrl: string;
  releasesUrl: string;
};

/** GitHub Releases 최신 버전 확인 결과 */
export type UpdateCheckResult = {
  currentVersion: string;
  latestVersion: string;
  hasUpdate: boolean;
  publishedAt: string | null;
  releaseNotes: string;
  releaseUrl: string;
  assetName: string | null;
  assetSize: number | null;
  canInstall: boolean;
};

/** 앱 업데이트 진행 단계 */
export type UpdateProgressStage = "downloading" | "verifying" | "installing" | "error";

/** 앱 업데이트 진행 상태 이벤트 페이로드 */
export type UpdateProgress = {
  stage: UpdateProgressStage;
  downloadedBytes: number;
  totalBytes: number | null;
  percent: number | null;
  message?: string;
};

/** 기본 YouTube Music 가사에 번역을 처음 저장할 때 함께 전달하는 원본 가사 시드 */
export type TranslationSeed = {
  source: "ytmusic";
  synced: boolean;
  lines: readonly LyricLine[];
};

/** AI 가사 번역 프로바이더 */
export type AiProvider = "openai" | "anthropic" | "gemini" | "custom";

/** AI 번역 성향: 자연스러운 의역 vs 원문 충실 */
export type TranslationStyle = "natural" | "faithful";

/** AI 번역 말투: 곡에 맞춰 자동 통일 vs 반말 고정 vs 해요체 고정 */
export type SpeechLevel = "auto" | "casual" | "polite";

/** AI 가사 번역 품질·성향 옵션 */
export type AiTranslationOptions = {
  style: TranslationStyle;
  speechLevel: SpeechLevel;
  polish: boolean;
};

/** AI 번역 모델 선택 항목 */
export type AiModelOption = {
  id: string;
  label: string;
};

/** 프로바이더별 요약(원본 API 키는 백엔드 밖으로 노출되지 않는다) */
export type AiProviderSummary = {
  provider: AiProvider;
  configured: boolean;
  hasApiKey: boolean;
  keyHint: string | null;
  baseUrl: string | null;
  customModel: string | null;
  fetchedModels: string[];
};

/** 전체 AI 번역 설정 요약 */
export type AiConfigSummary = {
  providers: AiProviderSummary[];
  selectedProvider: AiProvider | null;
  selectedModel: string | null;
  options: AiTranslationOptions;
};

/** 프로바이더 설정 저장 요청 */
export type SaveAiProviderInput = {
  provider: AiProvider;
  apiKey?: string;
  baseUrl?: string;
  customModel?: string;
  selectAsDefault?: boolean;
  activeModel?: string;
  fetchedModels?: string[];
};

/** 프로바이더 연결 테스트 요청 */
export type TestAiProviderInput = {
  provider: AiProvider;
  apiKey?: string;
  baseUrl?: string;
};

/** 프로바이더 연결 테스트 결과 */
export type TestAiProviderResult = {
  ok: boolean;
  modelCount: number;
  models: string[];
};

/** AI 한국어 가사 번역 요청 */
export type TranslateLyricsInput = {
  provider: AiProvider;
  model: string;
  title: string;
  artist: string;
  lines: string[];
  requestId?: string;
  options?: AiTranslationOptions;
};

/** AI 한국어 가사 번역 결과 */
export type TranslateLyricsResult = {
  translations: string[];
  provider: AiProvider;
  model: string;
};

export type LyricsBackupPreview = {
  token: string;
  newSongs: number;
  duplicates: { videoId: string; firstLine: string }[];
};

/** 요청 이름 → 인자와 돌려주는 값 */
export type Requests = {
  /** 곡을 검색해 `offset`번째부터 `limit`개. 가사가 저장된 곡인지 붙여 준다. */
  "songs:search": (query: string, offset: number, limit: number) => SongSearchPage;
  /** 곡 전체(제목·아티스트·곡 정보·가사). 영상 정보가 없어도 저장한 가사가 있으면 영상 ID를 제목으로 쓴다. */
  "songs:get": (videoId: string) => Song | null;
  /** 검색칸 미리보기용 곡 요약. 영상 정보와 저장한 가사가 모두 없으면 null이다. */
  "songs:preview": (videoId: string) => SongPreview | null;
  /** 최근에 저장하거나 고친 순서로 `offset`부터 `limit`곡과 저장된 전체 곡 수. */
  "songs:withLyrics": (limit: number, offset: number) => { tracks: Track[]; total: number };
  /** 가사가 없어도 버전은 함께 받는다. 편집을 시작할 때 읽은 버전으로만 저장할 수 있다. */
  "lyrics:stored": (videoId: string) => { lyricsVersion: number; lyrics: (Lyrics & { source: LyricsSource }) | null };
  "lyrics:export": (name: string, synced: boolean, text: string) => boolean;
  "lyrics:backup": () => boolean;
  "lyrics:previewBackup": () => LyricsBackupPreview | null;
  "lyrics:compareBackup": (token: string, videoId: string) => { current: Lyrics; backup: Lyrics };
  "lyrics:applyBackup": (token: string, overwriteIds: string[]) => { videoIds: string[] };
  "lyrics:cancelBackup": (token: string) => null;
  /** 통합 가사 검색(LRCLIB · NetEase · QQ Music · YouTube Music 공식 싱크 가사). */
  "lyrics:search": (search: LyricsSearch) => LyricsCandidate[];
  /**
   * 곡의 가사를 저장한다(이미 있으면 바꾼다. 바꾸기 전 가사는 변경 기록에 남는다).
   * 바꾸기 전 가사의 번역은 새 가사의 글이 같은 줄에 옮겨 붙는다.
   */
  "lyrics:save": (videoId: string, request: SaveLyricsRequest, expectedVersion: number) => SaveLyricsResult;
  /** 저장된 가사를 지운다. 지운 가사는 변경 기록에 남는다. */
  "lyrics:delete": (videoId: string, expectedVersion: number) => null;
  /** 시간이 붙은 가사 전체를 deltaMs만큼 늦춘다(음수면 당긴다). 옮기기 전 가사는 변경 기록에 남는다. */
  "lyrics:shift": (videoId: string, deltaMs: number, expectedVersion: number) => null;
  /** 저장된 가사의 줄마다 번역을 넣는다. 저장된 가사가 없는 기본 YouTube Music 가사는 `seed`를 함께 보내 한 번에 저장한다. */
  "lyrics:translate": (
    videoId: string,
    translations: string[],
    seed: TranslationSeed | null,
    expectedVersion: number,
  ) => { translatedCount: number };
  /** 이 곡의 가사 변경 기록(바뀌기 전에 쓰던 가사들). 최근에 바뀐 것부터다. */
  "lyrics:history": (videoId: string) => LyricsHistoryEntry[];
  /** 변경 기록의 가사를 지금 가사로 되돌린다. 그때까지 쓰던 가사는 변경 기록으로 간다. */
  "lyrics:restore": (videoId: string, historyId: number, expectedVersion: number) => null;
  /** YouTube Music 홈의 추천 묶음과 상단 분위기·활동 칩. 계정을 연결해야 한다. */
  "music:home": (params?: string) => MusicHome;
  /** YouTube Music 홈의 다음 추천 묶음 페이지를 이어 불러온다. */
  "music:homeMore": (continuation: string) => MusicHome;
  /** 백엔드 음악 캐시를 모두 비운다(수동 새로고침). */
  "music:refresh": () => null;
  /** YouTube Music 검색 자동완성: 추천/최근 검색어 + 바로가기 카드(노래·아티스트·앨범·플레이리스트) */
  "music:suggestions": (query: string) => SearchSuggestions;
  /** 계정의 YouTube Music 재생 기록. 날짜 묶음으로 나뉘어 최근 것부터 온다. */
  "music:history": () => HistorySection[];
  /** YouTube Music이 그 곡의 메뉴에 싣는 것(앨범·아티스트, 싫어요, 보관함 저장·고정 상태). 곡 메뉴를 열 때 받는다. */
  "music:trackMenu": (videoId: string) => TrackMenuInfo;
  /** 검색 결과의 상위 결과·동영상·아티스트·앨범·플레이리스트. 노래는 songs:search가 준다. */
  "music:search": (query: string) => MusicSearch;
  "music:collectionInfo": (kind: MusicCollection["kind"], id: string) => Pick<MusicCollection, "saved" | "editable" | "artistRuns">;
  "music:album": (id: string) => MusicCollection;
  /** 플레이리스트와 그 곡 전부. "좋아요 표시한 음악"은 ID가 LM이다. */
  "music:playlist": (id: string) => MusicCollection;
  "music:playlistPage": (id: string, mode: "first" | "next" | "all", visible: number) => MusicCollection;
  "music:artist": (id: string) => MusicArtist;
  /** 카드를 모아 보이는 화면(둘러보기와 거기서 가는 화면들, 아티스트의 앨범 전체). `params`는 그 화면에 붙는 글자이고 없으면 빈 글자다. */
  "music:browse": (id: string, params: string) => MusicBrowse;
  /** 그 곡에 이어 재생할 곡들(YouTube Music의 자동 재생). 계정을 연결하지 않았으면 비어 있다. */
  "music:upNext": (videoId: string) => Track[];
  /** 지금 재생 중인 곡의 관련 항목(추천 노래·재생목록·비슷한 아티스트 등) */
  "music:related": (videoId: string) => MusicShelf[];
  /** 아티스트·앨범·플레이리스트 기반 라디오(믹스) 트랙 목록 */
  "music:radio": (playlistId: string, params?: string) => Track[];
  /** 계정 보관함의 플레이리스트·앨범·아티스트(구독한 아티스트) */
  "library:get": () => MusicLibrary;
  /** 좋아요 표시한 곡의 영상 ID */
  "library:likedIds": () => string[];
  /** 계정에서 그 곡의 좋아요를 켜거나 끈다. */
  "library:setLiked": (videoId: string, liked: boolean) => null;
  /** 계정에서 그 곡의 싫어요를 켜거나 끈다. 켜면 좋아요는 꺼진다. */
  "library:setDisliked": (videoId: string, disliked: boolean) => null;
  /** 앨범이나 다른 사람의 플레이리스트를 계정 보관함에 저장하거나 뺀다. */
  "library:setSaved": (kind: MusicCollection["kind"], id: string, saved: boolean) => null;
  /** 아티스트 채널을 구독하거나 구독 해제한다. */
  "library:setSubscribed": (channelId: string, subscribed: boolean) => null;
  /** YouTube Music 메뉴 항목이 실어 준 표를 돌려보내 그 일을 계정에 적는다(곡의 보관함 저장·고정, 기록에서 삭제). */
  "library:sendFeedback": (token: string) => null;
  /** 곡을 담을 수 있는 내 플레이리스트(`videoId`는 담으려는 곡) */
  "library:editablePlaylists": (videoId: string) => EditablePlaylist[];
  /** 계정에 플레이리스트를 만들어 곡들을 담는다. 이름이 비면 기본 이름이 붙는다. 만든 플레이리스트를 돌려준다. */
  "library:createPlaylist": (
    name: string,
    videoIds: string[],
    privacy?: PlaylistPrivacy,
    description?: string,
  ) => EditablePlaylist;
  "library:renamePlaylist": (id: string, name: string) => null;
  "library:updatePlaylist": (
    id: string,
    patch: { name?: string; description?: string; privacy?: PlaylistPrivacy },
  ) => null;
  "library:deletePlaylist": (id: string) => null;
  /** 곡을 맨 뒤에 담는다. allowDuplicate가 아니면 이미 담긴 곡일 때 실패한다. */
  "library:addToPlaylist": (id: string, videoId: string, allowDuplicate?: boolean) => null;
  "library:removeFromPlaylist": (id: string, videoId: string, entryId?: string) => null;
  "library:movePlaylistTrack": (id: string, videoId: string, target: MoveTarget, entryId?: string, anchorId?: string) => null;
  /** 재생 엔진의 지금 상태. 그 뒤의 변화는 onPlayerState로 온다. */
  "player:state": () => PlayerState;
  /** 곡을 넣는다. `autoplay`가 아니면 넣어만 두고 재생(player:play)을 기다린다. `startMs`/`durationMs`로 복원 위치와 길이를 미리 알릴 수 있다. */
  "player:load": (videoId: string, autoplay: boolean, startMs?: number, durationMs?: number) => null;
  /** 멈춘 곡을 잇거나, 넣어 둔 곡·끝난 곡의 재생을 시작한다. */
  "player:play": () => null;
  "player:connect": () => null;
  "player:pause": () => null;
  "player:seek": (ms: number) => null;
  /** 음량(0~100). 0보다 크게 하면 음소거도 풀린다. */
  "player:setVolume": (volume: number) => null;
  "player:setMuted": (muted: boolean) => null;
  /** 오디오 스트림 품질("high" | "normal" | "low"). 재생 중인 곡은 현재 위치에서 새 품질로 전환된다. */
  "player:setQuality": (quality: AudioQuality) => null;
  /** 자연 종료 시 크로스페이드 전환 시간(0~12초). 0이면 끄기. */
  "player:setCrossfade": (seconds: number) => null;
  /** 자연 종료 시 크로스페이드로 이어질 다음 곡 ID. 없으면 null(한 곡 반복 포함). */
  "player:setNext": (videoId: string | null) => null;
  /** loudnessDb 기반 볼륨 평준화 켜기/끄기 */
  "player:setNormalize": (enabled: boolean) => null;
  /** 5밴드 그래픽 이퀄라이저 dB 값 설정 */
  "player:setEq": (bands: EqBands) => null;
  /** 미니 플레이어 창에서 메인 창의 이전/다음 곡 탐색을 실행한다. */
  "player:triggerKey": (key: PlayerKey) => null;
  /** 미니 플레이어 재생목록에서 선택한 곡으로 즉시 이동·재생한다. */
  "player:jumpTo": (videoId: string, index?: number) => null;
  /** AirPlay 장치 목록과 연결 상태 */
  "airplay:state": () => AirPlayState;
  /** Windows DNS-SD로 AirPlay 장치를 다시 찾는다 */
  "airplay:refresh": () => AirPlayState;
  /** 선택한 AirPlay 장치에 연결해 앱 오디오를 단독 출력한다 */
  "airplay:connect": (speakerId: string) => null;
  /** AirPlay 연결을 끊고 로컬 Windows 장치로 돌아간다 */
  "airplay:disconnect": () => null;
  /** AirPlay 재생 지연 시간(ms)을 바꾼다. 연결 중이면 새 지연으로 다시 연결한다. */
  "airplay:setLatency": (latencyMs: number) => null;
  "account:status": () => AccountStatus;
  /** Google 로그인 창을 연다. 로그인이 끝나기를 기다리지 않는다(상태는 onAccountChange로 온다). */
  "account:login": () => null;
  /** 앱 전용 로그인 세션을 지운다. */
  "account:disconnect": () => null;
  /** 창을 작업 표시줄로 내린다. */
  "window:minimize": () => null;
  /** 창을 화면에 꽉 채우거나, 꽉 채운 창을 이전 크기로 되돌린다. */
  "window:toggleMaximize": () => null;
  "window:close": () => null;
  /** 창이 화면에 꽉 차 있는지 */
  "window:isMaximized": () => boolean;
  /** 항상-위 데스크톱 미니 플레이어 모드를 켜거나 끈다. 최종 적용된 상태를 돌려준다. */
  "window:setMiniMode": (enabled: boolean, reducedMotion?: boolean) => boolean;
  /** 현재 항상-위 미니 플레이어 모드인지 */
  "window:isMiniMode": () => boolean;
  /** 앱 버전·설치 형태·저장소 링크 */
  "app:info": () => AppInfo;
  /** 허용된 외부 링크(GitHub 저장소·릴리즈 등)를 OS 기본 브라우저로 연다. */
  "app:openExternal": (url: string) => boolean;
  /** GitHub Releases에서 최신 버전을 확인한다. */
  "app:checkUpdate": () => UpdateCheckResult;
  /** 최신 업데이트를 내려받아 SHA-256 검증 후 설치를 시작한다. */
  "app:installUpdate": () => boolean;
  /** AI 번역 프로바이더 설정 요약(키 힌트·모델 목록·기본 선택) */
  "ai:config": () => AiConfigSummary;
  /** 프로바이더 API 키·커스텀 주소·모델 설정을 DPAPI 암호화 저장한다. */
  "ai:saveProvider": (input: SaveAiProviderInput) => AiConfigSummary;
  /** 마지막으로 선택한 AI 프로바이더와 모델을 저장한다. */
  "ai:setSelection": (provider: AiProvider, model: string) => AiConfigSummary;
  /** AI 번역 성향·말투·2단계 윤문 옵션을 저장한다. */
  "ai:setOptions": (options: AiTranslationOptions) => AiConfigSummary;
  /** 설정된 프로바이더에서 사용 가능한 모델 목록을 새로고침한다. */
  "ai:listModels": (provider: AiProvider) => AiConfigSummary;
  /** API 키와 주소로 연결 가능 여부 및 모델 목록을 확인한다. */
  "ai:testProvider": (input: TestAiProviderInput) => TestAiProviderResult;
  /** 가사 줄 목록을 선택한 AI 모델로 자연스러운 한국어로 번역한다. */
  "ai:translateLyrics": (input: TranslateLyricsInput) => TranslateLyricsResult;
  /** 진행 중인 AI 번역 요청을 중단한다. */
  "ai:cancelTranslate": (requestId: string) => boolean;
};

export type Channel = keyof Requests;

/** 허용되는 요청 이름 목록 */
const LISTED: Record<Channel, true> = {
  "songs:search": true,
  "songs:get": true,
  "songs:preview": true,
  "songs:withLyrics": true,
  "lyrics:stored": true,
  "lyrics:export": true,
  "lyrics:backup": true,
  "lyrics:previewBackup": true,
  "lyrics:compareBackup": true,
  "lyrics:applyBackup": true,
  "lyrics:cancelBackup": true,
  "lyrics:search": true,
  "lyrics:save": true,
  "lyrics:delete": true,
  "lyrics:shift": true,
  "lyrics:translate": true,
  "lyrics:history": true,
  "lyrics:restore": true,
  "music:home": true,
  "music:homeMore": true,
  "music:refresh": true,
  "music:suggestions": true,
  "music:history": true,
  "music:trackMenu": true,
  "music:search": true,
  "music:collectionInfo": true,
  "music:album": true,
  "music:playlist": true,
  "music:playlistPage": true,
  "music:artist": true,
  "music:browse": true,
  "music:upNext": true,
  "music:related": true,
  "music:radio": true,
  "library:get": true,
  "library:likedIds": true,
  "library:setLiked": true,
  "library:setDisliked": true,
  "library:setSaved": true,
  "library:setSubscribed": true,
  "library:sendFeedback": true,
  "library:editablePlaylists": true,
  "library:createPlaylist": true,
  "library:renamePlaylist": true,
  "library:updatePlaylist": true,
  "library:deletePlaylist": true,
  "library:addToPlaylist": true,
  "library:removeFromPlaylist": true,
  "library:movePlaylistTrack": true,
  "player:state": true,
  "player:load": true,
  "player:play": true,
  "player:connect": true,
  "player:pause": true,
  "player:seek": true,
  "player:setVolume": true,
  "player:setMuted": true,
  "player:setQuality": true,
  "player:setCrossfade": true,
  "player:setNext": true,
  "player:setNormalize": true,
  "player:setEq": true,
  "player:triggerKey": true,
  "player:jumpTo": true,
  "airplay:state": true,
  "airplay:refresh": true,
  "airplay:connect": true,
  "airplay:disconnect": true,
  "airplay:setLatency": true,
  "account:status": true,
  "account:login": true,
  "account:disconnect": true,
  "window:minimize": true,
  "window:toggleMaximize": true,
  "window:close": true,
  "window:isMaximized": true,
  "window:setMiniMode": true,
  "window:isMiniMode": true,
  "app:info": true,
  "app:openExternal": true,
  "app:checkUpdate": true,
  "app:installUpdate": true,
  "ai:config": true,
  "ai:saveProvider": true,
  "ai:setSelection": true,
  "ai:setOptions": true,
  "ai:listModels": true,
  "ai:testProvider": true,
  "ai:translateLyrics": true,
  "ai:cancelTranslate": true,
};

/** 계정 연결 상태가 바뀌면 백엔드가 화면에 알리는 이벤트 */
const ACCOUNT_CHANGED = "account:changed";
/** 창을 화면에 꽉 채우거나 되돌리면 백엔드가 화면에 알리는 이벤트. 꽉 차 있는지(boolean)를 보낸다. */
const WINDOW_MAXIMIZED = "window:maximized";
/** 데스크톱 미니 플레이어 모드가 켜지거나 꺼지면 백엔드가 화면에 알리는 이벤트 */
const WINDOW_MINI_MODE = "window:miniMode";
/** 재생 엔진의 상태가 바뀌면 백엔드가 화면에 알리는 이벤트. 상태 전체(PlayerState)를 보낸다. */
const PLAYER_STATE = "player:changed";
/** 미디어 키의 다음·이전 곡이 눌리면 백엔드가 화면에 알리는 이벤트 */
const PLAYER_KEY = "player:key";
/** 미니 플레이어 재생목록에서 특정 곡을 선택했을 때 백엔드가 메인 창에 알리는 이벤트 */
const PLAYER_JUMP_TO = "player:jumpTo";
/** 자연 종료 크로스페이드로 Deck B가 새 곡을 재생하기 시작한 순간 백엔드가 화면에 알리는 이벤트 */
const PLAYER_CROSSFADED = "player:crossfaded";
/** AirPlay 장치 목록·연결 상태가 바뀔 때 백엔드가 화면에 알리는 이벤트 */
const AIRPLAY_STATE = "airplay:changed";
/** 앱 업데이트 다운로드·검증·설치 진행 상태가 바뀔 때 백엔드가 화면에 알리는 이벤트 */
const APP_UPDATE_PROGRESS = "app:updateProgress";

/** 화면이 백엔드와 통신하는 브리지(window.bridge) */
export type Bridge = {
  invoke<K extends Channel>(channel: K, ...args: Parameters<Requests[K]>): Promise<Result<ReturnType<Requests[K]>>>;
  /** 계정 연결 상태가 바뀔 때마다 부른다. 돌려주는 함수로 그만 듣는다. */
  onAccountChange(handler: (status: AccountStatus) => void): () => void;
  /** 창이 화면에 꽉 차거나 이전 크기로 돌아올 때마다 부른다. 돌려주는 함수로 그만 듣는다. */
  onWindowMaximize(handler: (maximized: boolean) => void): () => void;
  /** 데스크톱 미니 플레이어 모드가 바뀔 때마다 부른다. 돌려주는 함수로 그만 듣는다. */
  onWindowMiniMode(handler: (mini: boolean) => void): () => void;
  /** 재생 엔진의 상태가 바뀔 때마다 부른다(재생 중에는 초당 몇 번). 돌려주는 함수로 그만 듣는다. */
  onPlayerState(handler: (state: PlayerState) => void): () => void;
  /** 미디어 키의 다음·이전 곡이 눌릴 때마다 부른다. 돌려주는 함수로 그만 듣는다. */
  onPlayerKey(handler: (key: PlayerKey) => void): () => void;
  /** 미니 플레이어 재생목록에서 특정 곡을 선택할 때마다 부른다. */
  onPlayerJumpTo(handler: (videoId: string, index?: number) => void): () => void;
  /** 자연 종료 크로스페이드로 다음 곡 전환이 시작될 때마다 부른다. 돌려주는 함수로 그만 듣는다. */
  onPlayerCrossfaded(handler: (videoId: string) => void): () => void;
  /** AirPlay 장치 목록·연결 상태가 바뀔 때마다 부른다. 돌려주는 함수로 그만 듣는다. */
  onAirPlayState(handler: (state: AirPlayState) => void): () => void;
  /** 앱 업데이트 진행 상태가 바뀔 때마다 부른다. 돌려주는 함수로 그만 듣는다. */
  onUpdateProgress(handler: (progress: UpdateProgress) => void): () => void;
};

declare global {
  interface Window {
    bridge: Bridge;
  }
}

type EventChannel = {
  handlers: Set<(payload: unknown) => void>;
  unlisten: (() => void) | null;
  disposed: boolean;
};

const eventChannels = new Map<string, EventChannel>();
const pendingListeners = new Set<Promise<unknown>>();

function subscribe<T>(eventName: string, handler: (payload: T) => void): () => void {
  const wrapped = handler as (payload: unknown) => void;
  let channel = eventChannels.get(eventName);
  if (!channel) {
    const created: EventChannel = { handlers: new Set(), unlisten: null, disposed: false };
    eventChannels.set(eventName, created);
    const ready = listen<unknown>(eventName, (event) => {
      if (created.disposed || created.handlers.size === 0) return;
      const targets = created.handlers.size === 1 ? created.handlers : [...created.handlers];
      for (const fn of targets) {
        fn(event.payload);
      }
    }).then(
      (unlisten) => {
        if (created.disposed) unlisten();
        else created.unlisten = unlisten;
      },
      () => {
        if (eventChannels.get(eventName) === created) eventChannels.delete(eventName);
        created.disposed = true;
      },
    );
    pendingListeners.add(ready);
    void ready.finally(() => {
      pendingListeners.delete(ready);
    });
    channel = created;
  }
  channel.handlers.add(wrapped);
  return () => {
    channel.handlers.delete(wrapped);
    if (channel.handlers.size === 0) {
      channel.disposed = true;
      if (eventChannels.get(eventName) === channel) eventChannels.delete(eventName);
      channel.unlisten?.();
      channel.unlisten = null;
    }
  };
}

function createTauriBridge(): Bridge {
  return {
    async invoke<K extends Channel>(channel: K, ...args: Parameters<Requests[K]>): Promise<Result<ReturnType<Requests[K]>>> {
      if (!Object.hasOwn(LISTED, channel)) {
        return { ok: false, error: "허용되지 않은 요청입니다." };
      }
      if (pendingListeners.size > 0) {
        await Promise.allSettled(Array.from(pendingListeners));
      }
      try {
        return await invoke<Result<ReturnType<Requests[K]>>>("ipc_call", { channel, args });
      } catch (error) {
        const message = typeof error === "string" ? error : error instanceof Error ? error.message : "일시적인 오류가 발생했습니다. 잠시 후 다시 시도해 주세요.";
        return { ok: false, error: message };
      }
    },
    onAccountChange: (handler) => subscribe<AccountStatus>(ACCOUNT_CHANGED, handler),
    onWindowMaximize: (handler) => subscribe<boolean>(WINDOW_MAXIMIZED, handler),
    onWindowMiniMode: (handler) => subscribe<boolean>(WINDOW_MINI_MODE, handler),
    onPlayerState: (handler) => subscribe<PlayerState>(PLAYER_STATE, handler),
    onPlayerKey: (handler) => subscribe<PlayerKey>(PLAYER_KEY, handler),
    onPlayerJumpTo: (handler) => subscribe<{videoId: string; index?: number}>(PLAYER_JUMP_TO, ({ videoId, index }) => handler(videoId, index)),
    onPlayerCrossfaded: (handler) => subscribe<string>(PLAYER_CROSSFADED, handler),
    onAirPlayState: (handler) => subscribe<AirPlayState>(AIRPLAY_STATE, handler),
    onUpdateProgress: (handler) => subscribe<UpdateProgress>(APP_UPDATE_PROGRESS, handler),
  };
}

/**
 * Tauri v2 커스텀 타이틀바(TopBar) 드래그/더블클릭(더블탭) 최대화 및 뒤로·앞으로(Alt+←/→, 마우스 옆 버튼) 보조.
 * Pointer Events로 마우스·2-in-1 터치·스타일러스를 함께 처리하며, 4px 이동 임계값 이후에 startDragging()을 호출해
 * 더블클릭 최대화가 Win32 모달 드래그 루프에 삼켜지지 않고, 트랙 목록([data-reorder])·팝오버·[data-no-window-drag]와 충돌하지 않는다.
 */
function attachWindowHelpers(): void {
  if (typeof window === "undefined" || typeof document === "undefined") return;

  const NO_DRAG_SELECTOR =
    "button, a, input, textarea, select, dialog, [popover], [role='dialog'], [role='alertdialog'], [role='menu'], [role='listbox'], [role='menuitem'], [role='option'], [role='slider'], [data-reorder], [data-queue-dock], [data-no-window-drag], [contenteditable]";

  let cachedHeader: HTMLElement | null = null;
  let cachedRect: { left: number; right: number; top: number; bottom: number } | null = null;
  let headerObserver: ResizeObserver | null = null;

  const clearCachedRect = () => {
    cachedRect = null;
  };
  window.addEventListener("resize", clearCachedRect, { passive: true });

  const setCachedHeader = (header: HTMLElement | null, rect?: DOMRect) => {
    if (cachedHeader !== header) {
      headerObserver?.disconnect();
      headerObserver = null;
      cachedHeader = header;
      if (header && typeof ResizeObserver !== "undefined") {
        headerObserver = new ResizeObserver(clearCachedRect);
        headerObserver.observe(header);
      }
    }
    cachedRect = rect ? { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom } : null;
  };

  const isDragHeader = (header: HTMLElement, rect: DOMRect): boolean => {
    if (rect.width <= 0 || rect.height <= 0) return false;
    const style = window.getComputedStyle(header);
    const appRegion = style.getPropertyValue("-webkit-app-region").trim() || style.getPropertyValue("app-region").trim();
    return appRegion === "drag" || (style.position === "fixed" && rect.top <= 1 && rect.width >= window.innerWidth - 2);
  };

  const hitDragHeader = (x: number, y: number, target: Element | null): HTMLElement | null => {
    if (cachedHeader?.isConnected) {
      if (target && cachedHeader.contains(target) && target !== cachedHeader) return null;
      if (cachedRect) {
        return y >= cachedRect.top && y <= cachedRect.bottom && x >= cachedRect.left && x <= cachedRect.right
          ? cachedHeader
          : null;
      }
      const rect = cachedHeader.getBoundingClientRect();
      if (isDragHeader(cachedHeader, rect)) {
        setCachedHeader(cachedHeader, rect);
        return y >= rect.top && y <= rect.bottom && x >= rect.left && x <= rect.right ? cachedHeader : null;
      }
      setCachedHeader(null);
    } else if (cachedHeader) {
      setCachedHeader(null);
    }
    const headers = document.querySelectorAll<HTMLElement>("header");
    for (const header of headers) {
      const rect = header.getBoundingClientRect();
      if (isDragHeader(header, rect)) {
        setCachedHeader(header, rect);
        return y >= rect.top && y <= rect.bottom && x >= rect.left && x <= rect.right ? header : null;
      }
    }
    return null;
  };

  let lastTitlebarDownAt = 0;
  let lastTitlebarDownX = 0;
  let lastTitlebarDownY = 0;
  let stopActiveDrag: (() => void) | null = null;

  window.addEventListener(
    "pointerdown",
    (event: PointerEvent) => {
      if (!event.isPrimary || event.button !== 0 || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
      const target = event.target instanceof Element ? event.target : null;
      if (target && (target.closest(NO_DRAG_SELECTOR) || target.closest(":popover-open"))) return;
      const header = hitDragHeader(event.clientX, event.clientY, target);
      if (!header) return;
      if (target && header.contains(target) && target !== header) return;
      if (document.querySelector("dialog[open]")) return;

      stopActiveDrag?.();

      event.preventDefault();
      event.stopPropagation();
      if (document.activeElement instanceof HTMLElement && document.activeElement !== document.body) {
        document.activeElement.blur();
      }

      const now = event.timeStamp;
      const doubleSlop = event.pointerType === "touch" ? 24 : 6;
      const isDouble =
        event.detail >= 2 ||
        (lastTitlebarDownAt > 0 &&
          now - lastTitlebarDownAt <= 450 &&
          Math.hypot(event.clientX - lastTitlebarDownX, event.clientY - lastTitlebarDownY) <= doubleSlop);
      if (isDouble) {
        lastTitlebarDownAt = 0;
        void window.bridge.invoke("window:toggleMaximize");
        return;
      }

      lastTitlebarDownAt = now;
      lastTitlebarDownX = event.clientX;
      lastTitlebarDownY = event.clientY;

      // Defer native startDragging() until a 4px drag threshold so click/tap #1 of a double-click
      // does not enter Win32's modal WM_NCLBUTTONDOWN move loop and swallow click/tap #2.
      const pointerId = event.pointerId;
      const isMouse = event.pointerType === "mouse";
      const startX = event.clientX;
      const startY = event.clientY;
      const stop = () => {
        window.removeEventListener("pointermove", onMove, true);
        window.removeEventListener("pointerup", onEnd, true);
        window.removeEventListener("pointercancel", onEnd, true);
        window.removeEventListener("blur", stop);
        if (stopActiveDrag === stop) stopActiveDrag = null;
      };
      const onEnd = (end: PointerEvent) => {
        if (end.pointerId === pointerId) stop();
      };
      const onMove = (move: PointerEvent) => {
        if (move.pointerId !== pointerId) return;
        if (isMouse && (move.buttons & 1) === 0) {
          stop();
          return;
        }
        if (Math.hypot(move.clientX - startX, move.clientY - startY) >= 4) {
          stop();
          lastTitlebarDownAt = 0;
          void invoke("plugin:window|start_dragging").catch(() => {});
        }
      };
      stopActiveDrag = stop;
      window.addEventListener("pointermove", onMove, true);
      window.addEventListener("pointerup", onEnd, true);
      window.addEventListener("pointercancel", onEnd, true);
      window.addEventListener("blur", stop);
    },
    true,
  );

  // 브라우저 뒤로·앞으로: Alt+←/→ 및 마우스 XButton1/XButton2(button 3/4)
  window.addEventListener("keydown", (event: KeyboardEvent) => {
    if (event.altKey && !event.ctrlKey && !event.shiftKey && !event.metaKey) {
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        window.history.back();
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        window.history.forward();
      }
    }
  });

  window.addEventListener("mouseup", (event: MouseEvent) => {
    if (event.button === 3) {
      event.preventDefault();
      window.history.back();
    } else if (event.button === 4) {
      event.preventDefault();
      window.history.forward();
    }
  });
}

if (typeof window !== "undefined" && !window.bridge) {
  window.bridge = createTauriBridge();
  attachWindowHelpers();
}
