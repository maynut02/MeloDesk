/**
 * Rust 네이티브 오디오 재생 엔진(src-tauri/src/audio/engine.rs)이 화면에 알려 주는 상태.
 * - idle: 아무 곡도 넣지 않았다.
 * - loading: 곡을 불러오는 중이고, 불러오면 바로 재생한다.
 * - buffering: 재생하다 잠깐 멈춰 데이터를 받는 중이다.
 * - paused: 멈춰 있다. 넣어만 두고 아직 재생하지 않은 곡도 이것이다.
 * - ended: 곡이 끝까지 재생됐다. 엔진은 다음 곡을 스스로 틀지 않는다(다음 곡은 화면의 현재 재생목록이 정한다).
 * - error: 재생할 수 없다. 까닭은 `error`에 있다.
 */
export type PlayerStatus = "idle" | "loading" | "playing" | "buffering" | "paused" | "ended" | "error";

export type PlaybackError = "account" | "offline" | "unavailable" | "interrupted" | "load" | "loginFailed";

export const playbackMessages: Record<PlaybackError, string> = {
  account: "재생하려면 로그인이 필요합니다",
  loginFailed: "로그인 창 열기 실패",
  offline: "인터넷 연결 확인",
  unavailable: "재생 불가",
  interrupted: "재생 중단",
  load: "곡 불러오기 실패",
};

export function recoveryLabel(error: PlaybackError): string {
  return error === "account" ? "계정 연결" : "다시 시도";
}

export type PlayerState = {
  /** 엔진에 넣은 곡. 넣지 않았으면 null이다. */
  videoId: string | null;
  status: PlayerStatus;
  /** `at`에 읽은 재생 위치(ms). 재생 중이면 그 뒤로 흐른 시간을 더한 것이 지금 위치다. */
  positionMs: number;
  /** `positionMs`를 읽은 시각(Date.now()) */
  at: number;
  /** 곡 길이(ms). 불러오기 전에는 0이다. */
  durationMs: number;
  /** 음량(0~100) */
  volume: number;
  muted: boolean;
  error: PlaybackError | null;
  /** YouTube Music이 광고를 틀고 있다(Premium이 아닌 계정). 끝나면 곡이 이어진다. */
  ad: boolean;
};

/** 키보드의 미디어 키(다음 곡·이전 곡). 재생·일시정지 키는 엔진이 직접 받아 상태로 알린다. */
export type PlayerKey = "next" | "previous";

export const IDLE_PLAYER: PlayerState = {
  videoId: null,
  status: "idle",
  positionMs: 0,
  at: 0,
  durationMs: 0,
  volume: 100,
  muted: false,
  error: null,
  ad: false,
};

/** 재생 중으로 보이는 상태. 불러오는 중과 버퍼링은 곧 소리가 나므로 재생 중이다. */
export function isPlaying(status: PlayerStatus): boolean {
  return status === "playing" || status === "buffering" || status === "loading";
}
