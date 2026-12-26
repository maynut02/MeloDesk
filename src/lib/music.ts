import type { Track } from "./song";

/** 원본 메타데이터는 검색과 분류에 그대로 쓰고, 표시할 때만 구분 기호를 뺀다. */
export function displaySubtitle(text: string): string {
  return text.replace(/\s+[·•]\s+/g, "\u2002");
}

/**
 * YouTube Music에서 받아 화면에 그리는 것들. Rust 백엔드(src-tauri/src/music.rs, src-tauri/src/library.rs)가 YouTube 응답을 이 모양으로 추려 준다.
 * 곡은 앱의 다른 목록과 같은 곡 줄(Track)로 다룬다.
 */

/** 곡이 아닌 것: 누르면 그 화면으로 들어간다. */
export type MusicLinkKind = "album" | "artist" | "playlist";

export type MusicLink = {
  kind: MusicLinkKind;
  /** 앨범은 "MPREb_…", 아티스트는 채널 ID("UC…"), 플레이리스트는 플레이리스트 ID("PL…", "LM" 등) */
  id: string;
  title: string;
  /** 제목 아래 한 줄("앨범 • Synthion • 2026년", "재생목록 • 트랙 27개"). 없으면 빈 글자다. */
  subtitle: string;
  thumbnail: string | null;
};

/**
 * 카드를 모아 보이는 화면(lib/routes의 browseHref)을 가리키는 것: 둘러보기에서 가는 화면들(최신 음악, 차트, 분위기 및 장르)과
 * 아티스트의 앨범 전체. `params`는 YouTube가 그 화면에 붙여 준 글자이고, 없으면 빈 글자다.
 */
export type BrowseTarget = { id: string; params: string };

/** 그런 화면으로 가는 카드(둘러보기의 "차트", 분위기·장르의 "편안한 분위기"). 그림 없이 이름만 있다. */
export type MusicBrowseLink = BrowseTarget & { kind: "browse"; title: string };

/** 묶음에 놓이는 카드 하나. 곡이면 누를 때 재생하고, 아니면 그 화면으로 간다. */
export type MusicCard = { kind: "song"; track: Track } | MusicLink | MusicBrowseLink;

/** 묶음의 "모두 보기"가 가는 곳: 플레이리스트 화면이거나 카드를 모아 보이는 화면 */
export type ShelfMore = { kind: "playlist"; id: string } | ({ kind: "browse" } & BrowseTarget);

/** 이름이 붙은 카드 묶음(홈의 "다시 듣기", 아티스트 화면의 "앨범") */
export type MusicShelf = {
  /** 이름이 없는 묶음(둘러보기 맨 위의 버튼들)은 빈 글자다. */
  title: string;
  cards: MusicCard[];
  /** 묶음 전체를 보는 화면. 없으면 null이다. */
  more: ShelfMore | null;
  /** 옆으로 넘기는 한 줄이 아니라 여러 줄로 다 펼쳐 보이는 묶음(아티스트의 앨범 전체, 분위기·장르) */
  grid: boolean;
};

/** 홈 상단의 분위기·활동 필터 칩("운동", "휴식", "집중" 등) */
export type HomeChip = {
  label: string;
  params: string;
  selected: boolean;
};

/** YouTube Music 홈 화면 응답: 상단 필터 칩과 추천 묶음들 */
export type MusicHome = {
  shelves: MusicShelf[];
  chips: HomeChip[];
  /** 다음 추천 묶음 페이지를 이어 불러오는 토큰. 없으면 null/생략이다. */
  continuation?: string | null;
};

/** YouTube Music 검색 자동완성의 추천·최근 검색어 항목 */
export type SearchSuggestionQuery = {
  text: string;
  history: boolean;
};

/** YouTube Music 통합 검색 자동완성(/music/get_search_suggestions): 추천 검색어 + 바로가기 카드(노래·아티스트·앨범·플레이리스트) */
export type SearchSuggestions = {
  queries: SearchSuggestionQuery[];
  items: MusicCard[];
};

/** 검색 결과 최상단의 "상위 결과" 카드(musicCardShelfRenderer) */
export type MusicTopResult = {
  card: MusicCard;
  subtitle: string;
  thumbnail: string | null;
  radioId?: string | null;
  radioParams?: string | null;
  subItems: MusicCard[];
};

/** 카드를 모아 보이는 화면 하나. 이름이 없는 화면(둘러보기)은 `title`이 빈 글자다. */
export type MusicBrowse = { title: string; shelves: MusicShelf[] };

/** 아티스트 줄의 한 조각: 이름이거나 이름 사이를 잇는 글자(" 및 "). 아티스트 화면이 있는 이름에만 `id`가 있다. */
export type ArtistRun = { text: string; id: string | null };

/** 플레이리스트 공개 범위 */
export type PlaylistPrivacy = "public" | "unlisted" | "private";

export const PLAYLIST_PRIVACY_OPTIONS: readonly { value: PlaylistPrivacy; label: string }[] = [
  { value: "private", label: "비공개" },
  { value: "unlisted", label: "일부 공개" },
  { value: "public", label: "공개" },
];

/** 곡이 담긴 것 하나: 앨범이나 플레이리스트 */
export type MusicCollection = {
  kind: "album" | "playlist";
  id: string;
  title: string;
  /** 종류와 연도("앨범 • 2026년", "재생목록 • 비공개 • 2026") */
  subtitle: string;
  /** 앨범·플레이리스트 설명 */
  description: string;
  /** 앨범의 아티스트. 플레이리스트는 비어 있다. */
  artist: string;
  /** `artist`를 조각낸 것. 아티스트 화면이 있는 이름은 그 화면으로 잇는다. 조각을 알 수 없으면 비어 있다. */
  artistRuns: ArtistRun[];
  thumbnail: string | null;
  tracks: Track[];
  /** 남은 곡이 있으면 표시한다. 이어받기 토큰은 앱의 세션 캐시에만 둔다. */
  playlistProgress?: { retry: boolean };
  /** 내 계정의 플레이리스트라 이름과 곡을 고칠 수 있다. */
  editable: boolean;
  /** 계정 보관함에 저장했는지. 저장하는 것이 아니면(내 플레이리스트, 좋아요 표시한 음악) null이다. */
  saved: boolean | null;
  /** 내 플레이리스트의 공개 범위 */
  privacy?: PlaylistPrivacy | null;
  /** 컬렉션 기반 믹스/라디오 재생목록 ID */
  radioId?: string | null;
  radioParams?: string | null;
};

export type MusicArtist = {
  id: string;
  name: string;
  thumbnail: string | null;
  /** YouTube Music이 머리말에 보이는 글 그대로("구독자 1040만명"). 없으면 빈 글자다. */
  subscribers: string;
  /** "월간 시청자 2550만명". 듣는 사람이 적은 아티스트에는 없다(빈 글자). */
  monthlyListeners: string;
  /** 구독 여부 (계정 연결 시) */
  subscribed?: boolean | null;
  /** 아티스트 소개 글 */
  description: string;
  /** 아티스트 전체 셔플 재생목록 ID (RDAO…) */
  shuffleId?: string | null;
  shuffleParams?: string | null;
  /** 아티스트 라디오(믹스) 재생목록 ID (RDEM…) */
  radioId?: string | null;
  radioParams?: string | null;
  /** 인기곡 */
  songs: Track[];
  /** 인기곡 전체를 보는 화면. 없으면 null이다. */
  songsMore: ShelfMore | null;
  /** 앨범, 싱글, 동영상, 비슷한 아티스트 등 */
  shelves: MusicShelf[];
};

/** 검색 결과에서 곡이 아닌 것들 + 상위 결과 + 동영상. 노래는 songs:search가 따로 준다. */
export type MusicSearch = {
  failedSections?: ("topResult" | "videos" | "artists" | "albums" | "playlists")[];
  topResult?: MusicTopResult | null;
  videos: Track[];
  artists: MusicLink[];
  albums: MusicLink[];
  playlists: MusicLink[];
};

/** 보관함의 플레이리스트. 내가 만든 것이면 이름을 바꾸거나 지울 수 있다. */
export type LibraryPlaylist = MusicLink & { editable: boolean };

/** 계정 보관함. 최근에 듣거나 담은 것부터다. */
export type MusicLibrary = { playlists: LibraryPlaylist[]; albums: MusicLink[]; artists: MusicLink[] };

/** 곡을 담을 수 있는 내 플레이리스트 */
export type EditablePlaylist = { id: string; title: string };

/**
 * 켜고 끄는 YouTube Music 메뉴 항목(보관함에 저장, 다시 듣기에 고정). `on`은 지금 켜져 있는지고,
 * `token`은 지금 상태를 뒤집을 때, `undoToken`은 그것을 되돌릴 때 YouTube에 돌려보내는 표다.
 */
export type MenuToggle = { on: boolean; token: string; undoToken: string };

/** YouTube Music이 그 곡의 메뉴에 싣는 것 가운데 앱의 곡 메뉴가 쓰는 것. 메뉴를 열 때 받는다. */
export type TrackMenuInfo = {
  /** "앨범으로 이동"이 가는 앨범. 앨범이 없는 곡(영상)은 null이다. */
  albumId: string | null;
  /** "아티스트 페이지로 이동"이 가는 아티스트 */
  artistId: string | null;
  /** 싫어요를 눌러 둔 곡인지 */
  disliked: boolean;
  /** 보관함에 저장. 그 항목이 없는 곡은 null이다. */
  library: MenuToggle | null;
  /** 다시 듣기에 고정 */
  pin: MenuToggle | null;
};

/** 계정의 재생 기록에 있는 곡. `removeToken`은 기록에서 지울 때 YouTube에 돌려보내는 표다. */
export type HistoryTrack = Track & { removeToken: string | null };

/** 재생 기록의 한 묶음("오늘", "어제", "이번 주") */
export type HistorySection = { title: string; tracks: HistoryTrack[] };

/** "좋아요 표시한 음악"의 플레이리스트 ID. YouTube Music이 계정마다 같은 이름으로 준다. */
export const LIKED_PLAYLIST_ID = "LM";
/** 플레이리스트 이름의 최대 길이(YouTube의 제한) */
export const MAX_PLAYLIST_NAME_LENGTH = 150;
/** 플레이리스트 설명의 최대 길이 */
export const MAX_PLAYLIST_DESCRIPTION_LENGTH = 5000;
/** 새 목록 생성 요청 한 건의 상한. Rust의 MAX_NEW_PLAYLIST_TRACKS와 같다. */
export const MAX_NEW_PLAYLIST_TRACKS = 500;
export const PLAYLIST_LIMIT_MESSAGE = `새 플레이리스트에는 한 번에 ${MAX_NEW_PLAYLIST_TRACKS}곡까지 담을 수 있습니다.`;

/** 플레이리스트 안에서 곡을 옮길 자리: 그 곡 바로 뒤(after)나 바로 앞(before). 맨 앞으로 옮길 때만 before를 쓴다. */
export type MoveTarget = { after: string } | { before: string };

const BROWSE_PARAMS = /^[\w%=.-]{0,2000}$/;

/** YouTube가 화면에 붙여 준 글자(BrowseTarget의 params)로 쓸 수 있는 글자인지. 주소와 요청에 넣기 전에 확인한다. */
export function isBrowseParams(value: string): boolean {
  return BROWSE_PARAMS.test(value);
}

/** 둘러보기 화면이 보이는 YouTube Music 화면 */
export const EXPLORE_BROWSE_ID = "FEmusic_explore";
