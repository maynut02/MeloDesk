import { formatTime } from "./lyrics";

export type LyricLine = {
  /** 이 줄이 시작되는 재생 시각(ms). 시각 없는 가사(Lyrics.synced가 false)의 줄은 뜻이 없어 모두 0이다. */
  startMs: number;
  /** 이 줄이 끝나는 재생 시각(ms). 없으면 다음 줄이 시작될 때까지 유지된다. */
  endMs?: number;
  text: string;
  translation?: string;
  /** 새 연의 첫 줄(붙여 넣은 글에서 빈 줄 뒤에 온 줄). 시각 없는 가사에만 있고, 앞에 연 사이 간격을 둔다. */
  stanza?: true;
};

/**
 * 가사 한 벌. `synced`면 줄마다 시각이 있어(startMs 오름차순) 재생에 맞춰 줄을 밝히고,
 * 아니면 시각 없는 가사라 적힌 순서대로 전체를 보이기만 한다.
 */
export type Lyrics = { synced: boolean; lines: LyricLine[] };

/**
 * YouTube Music이 곡에 붙여 보여 주는 가사. 모바일 API에서 타임스탬프가 내려오면 `synced: true`, 아니면 시각 없는 가사다.
 * `credit`은 그 아래에 적힌 출처 글("출처: Musixmatch")이고, 없으면 빈 글자다.
 */
export type MusicLyrics = { synced?: boolean; lines: LyricLine[]; credit: string };

/** 곡 정보의 크레딧 한 항목. 역할은 YouTube가 준 영문 그대로(예: "Composer")다. */
export type Credit = { role: string; names: string[] };

/** YouTube Music 자동 생성 음원의 곡 정보 */
export type TrackInfo = {
  /** YouTube Music에 보이는 제목. "(feat. …)"가 붙어 있을 수 있다. */
  title: string;
  /** YouTube Music에 보이는 주 아티스트. 비어 있을 수 있다. */
  artists: string[];
  /** 영상 설명에 적힌 참여자 전체(주 아티스트·피처링·작곡가 등이 섞여 있다). 중복은 지웠다. */
  contributors: string[];
  album: string;
  /** 앨범 화면의 ID("MPREb_…"). YouTube Music이 앨범으로 잇지 않은 곡은 null이다. */
  albumId: string | null;
  /**
   * 아티스트 화면이 있는 이름과 그 화면의 ID(채널 ID). YouTube Music이 곡의 아티스트 줄에서 이어 준 이름과,
   * 그 이름이 괄호에 함께 적은 다른 표기("아이유(IU)"의 "아이유", "IU")가 있다.
   */
  artistIds: Record<string, string>;
  /** 음원 유통사("Provided to YouTube by" 뒤의 이름) */
  distributor: string;
  /** "YYYY-MM-DD" */
  releaseDate?: string;
  /** "℗ 2026 Synthion" 같은 저작권 줄 */
  copyrights: string[];
  credits: Credit[];
  durationSec: number;
};

export type Song = {
  /** YouTube 영상 ID. 곡의 기본 키로 쓴다. */
  videoId: string;
  title: string;
  /** 화면에 보일 아티스트 줄("A, B, C") */
  artist: string;
  /** 아티스트 한 사람씩. 이름마다 그 아티스트 화면(info.artistIds에 있을 때)이나 검색으로 이어진다. */
  artists: string[];
  /**
   * YouTube Music 자동 생성 음원(앨범아트 한 장이 멈춰 있는 영상)인지.
   * 이런 영상은 화면이 썸네일과 같아서, 플레이어 대신 썸네일을 덮어 보여 줘도 차이가 없다.
   * null은 아직 모르는 것이다: 곡 데이터를 받기 전에 목록의 줄로 먼저 띄운 곡인데, 그 줄도 몰랐다(Track.artTrack).
   */
  artTrack: boolean | null;
  /** 저장된 가사의 줄. 저장된 가사가 없으면 비어 있다. */
  lines: LyricLine[];
  /** 가사의 줄마다 시각이 있는지(Lyrics.synced). 가사가 없으면 true다. */
  lyricsSynced: boolean;
  /** 저장된 가사의 버전. 삭제해도 갱신된다. null은 아직 읽지 않은 목록 미리보기다. */
  lyricsVersion: number | null;
  /** 자동 생성 음원이면 YouTube에서 받은 곡 정보 */
  info?: TrackInfo;
  /** 가사를 어떻게 등록했는지. 가사가 없으면 없다. */
  lyricsSource?: LyricsSource;
  /**
   * 저장된 가사가 없는 곡에 YouTube Music이 주는 가사. 저장한 것이 아니라 보이기만 하며(번역을 붙이거나 버전 기록에 남지 않는다),
   * 저장하면 `lines`로 온다. 저장된 가사가 있거나 YouTube Music에 가사가 없으면 없다.
   */
  musicLyrics?: MusicLyrics;
};

const EMPTY_LYRICS: LyricLine[] = [];

/** 재생 화면에 보이는 가사의 줄: 저장된 가사, 없으면 YouTube Music이 주는 가사. 둘 다 없으면 비어 있다. */
export function shownLyricLines(song: Pick<Song, "lines" | "musicLyrics">): LyricLine[] {
  return song.lines.length > 0 ? song.lines : (song.musicLyrics?.lines ?? EMPTY_LYRICS);
}

/**
 * 가사 출처. DB `lyrics.source`와 같다.
 * 'manual': 직접 붙여 넣음(싱크 맞추기 포함), 'lrclib': LRCLIB, 'ytmusic': YouTube Music,
 * 'netease': NetEase Cloud Music, 'qqmusic': QQ Music(텐센트).
 */
export type LyricsSource = "manual" | "lrclib" | "ytmusic" | "netease" | "qqmusic";

/** 가사 검색 소스 필터 */
export type LyricsProviderFilter = "all" | "lrclib" | "netease" | "qqmusic";

/**
 * 가사 저장 요청(lib/bridge의 lyrics:save).
 * 직접 입력은 parseManualLyrics로 확인한 미리보기를 함께 보내 저장 전 다시 대조한다.
 */
export type SaveLyricsRequest =
  | { source: "lrclib"; lrclibId: number }
  | { source: "netease"; songId: number }
  | { source: "qqmusic"; songMid: string }
  | { source: "manual"; text: string; preview?: Lyrics }
  | { source: "ytmusic" };

/** 가사를 저장한 결과. `carried`는 바꾸기 전 가사에서 옮겨 붙인 번역의 줄 수다(lib/lyrics의 carryTranslations). */
export type SaveLyricsResult = { lineCount: number; carried: number };

/** 가사 검색 탭에 보이는 통합 후보 하나 (YouTube Music, LRCLIB, NetEase, QQ Music) */
export type LyricsCandidate = {
  provider: LyricsSource;
  id: string;
  trackName: string;
  artistName: string;
  albumName: string | null;
  durationSec: number;
  synced: boolean;
  lineCount: number;
  preview: LyricLine[];
};

/** 변경 기록 하나: 다른 가사로 바뀌기 전에 쓰던 가사 */
export type LyricsHistoryEntry = {
  id: number;
  source: LyricsSource;
  /** 이 가사를 저장한 시각(ISO 8601) */
  savedAt: string;
  /** 시간이 붙은 가사였는지 */
  synced: boolean;
  lineCount: number;
  /** 번역이 붙은 줄 수 */
  translatedCount: number;
  /** 앞 몇 줄 미리보기 */
  preview: LyricLine[];
};

/** 검색칸 미리보기에 쓰는 곡 요약 */
export type SongPreview = Pick<Song, "videoId" | "title" | "artist" | "artTrack"> & {
  hasLyrics: boolean;
};

/** 차트 순위 변동 방향(상승, 하락, 유지). YouTube Music 응답의 customIndexColumn에서 함께 받는다. */
export type RankTrend = "up" | "down" | "same";

/**
 * 목록(현재 재생목록, 플레이리스트)에 담는 곡 한 줄. 곡 데이터(가사 등)를 받지 않아도 줄을 그릴 수 있는 만큼만 담는다.
 * 길이를 모르면 null이다. `artTrack`(Song.artTrack)은 목록을 준 쪽이 알 때만 있다. 재생 화면이 곡 데이터를 받기 전에도
 * 앨범아트를 처음부터 맞는 모양으로 보이는 데 쓴다.
 */
export type Track = Pick<Song, "videoId" | "title" | "artist"> & {
  /** 저장된 플레이리스트의 항목 ID. 같은 영상이 여러 번 있어도 서로 다르다. */
  setVideoId?: string;
  durationSec: number | null;
  artTrack?: boolean;
  rank?: number;
  rankTrend?: RankTrend;
  /** YouTube Music이 내려 주는 재생수·조회수 텍스트("재생 12만회", "조회수 5.6억회" 등). 없으면 생략한다. */
  plays?: string;
};

/** 검색 결과 한 줄. 검색칸 목록과 검색 결과 화면(/search)이 쓴다. */
export type SongSearchResult = Track & { hasLyrics: boolean };

/** 검색 결과 한 묶음. hasMore면 뒤에 더 있다. */
export type SongSearchPage = { results: SongSearchResult[]; hasMore: boolean };

/** 검색 결과 화면이 한 번에 불러오는 곡 수. 첫 묶음도 같은 크기다. */
export const SEARCH_PAGE_SIZE = 20;

/** 곡 줄(검색 결과, 아티스트 인기곡, 앨범·플레이리스트)의 둘째 줄: "아티스트, 재생수, 길이". 모르는 것은 빼고, 좁은 목록에서는 재생수를 생략한다. */
export function trackMeta(
  track: Pick<Track, "artist" | "durationSec" | "plays">,
  options?: { showPlays?: boolean },
): string {
  const duration = track.durationSec ? formatTime(track.durationSec * 1000) : "";
  const plays = options?.showPlays !== false && track.plays ? track.plays : "";
  return [track.artist, plays, duration].filter(Boolean).join("\u2002");
}

/** 곡 묶음(현재 재생목록, 플레이리스트)의 요약: "12곡, 48분", "30곡, 1시간 52분". 길이를 아는 곡만 더하고, 하나도 모르면 곡 수만 말한다. */
export function tracksSummary(tracks: readonly Pick<Track, "durationSec">[]): string {
  let totalSec = 0;
  for (let i = 0; i < tracks.length; i++) {
    totalSec += tracks[i].durationSec ?? 0;
  }
  const minutes = Math.round(totalSec / 60);
  const count = `${tracks.length.toLocaleString("ko-KR")}곡`;
  if (minutes === 0) return count;
  const hours = Math.floor(minutes / 60);
  const length = hours === 0 ? `${minutes}분` : minutes % 60 === 0 ? `${hours}시간` : `${hours}시간 ${minutes % 60}분`;
  return `${count}\u2002${length}`;
}

/** 재생 화면의 창 제목 */
export function playPageTitle(song: Pick<Song, "title" | "artist">): string {
  return `${song.title} - ${song.artist}`;
}
