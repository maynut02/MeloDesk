const VIDEO_ID = /^[\w-]{11}$/;
export const MUSIC_ID = /^[\w-]{2,100}$/;

/** YouTube 영상 ID 형식(영문·숫자·-·_ 11자)인지 확인한다. */
export function isVideoId(value: string): boolean {
  return VIDEO_ID.test(value);
}

export function thumbnailUrls(videoId: string): string[] {
  if (!isVideoId(videoId)) return [];
  const encoded = encodeURIComponent(videoId);
  return [
    `https://i.ytimg.com/vi/${encoded}/maxresdefault.jpg`,
    `https://i.ytimg.com/vi/${encoded}/hqdefault.jpg`,
  ];
}

/** 목록·미리보기용 작은 썸네일(320×180, 위아래 띠 없음). 가운데를 정사각형으로 자르면 음원 영상의 앨범아트가 된다. */
export function smallThumbnailUrl(videoId: string): string {
  if (!isVideoId(videoId)) return "";
  return `https://i.ytimg.com/vi/${encodeURIComponent(videoId)}/mqdefault.jpg`;
}

/**
 * YouTube Music에서 그 곡을 여는 주소. 곡 메뉴의 "공유"가 복사해 주는 주소다
 * (이 앱 검색칸에 붙여 넣어도 그 곡이 열린다).
 */
export function musicWatchUrl(videoId: string): string {
  if (!isVideoId(videoId)) return "";
  return `https://music.youtube.com/watch?v=${encodeURIComponent(videoId)}`;
}

/** YouTube Music에서 그 앨범·아티스트·플레이리스트를 여는 주소. 메뉴의 "공유"가 복사해 주는 주소다. */
export function musicShareUrl(link: { kind: "album" | "playlist" | "artist"; id: string }): string {
  if (!MUSIC_ID.test(link.id)) return "";
  const encoded = encodeURIComponent(link.id);
  if (link.kind === "album") return `https://music.youtube.com/browse/${encoded}`;
  if (link.kind === "artist") return `https://music.youtube.com/channel/${encoded}`;
  return `https://music.youtube.com/playlist?list=${encoded}`;
}

/**
 * YouTube·YouTube Music 링크에서 영상 ID를 꺼낸다. 링크가 아니거나 찾지 못하면 null이다.
 * 링크 없이 ID만 쓴 글자는 여기서 다루지 않는다. "Cheerleader"처럼 11자인 낱말도 ID 모양이라 글자만으로는 가를 수 없다.
 */
export function videoIdFromLink(input: string): string | null {
  const text = input.trim();
  if (!/[./]/.test(text)) return null;

  let url: URL;
  try {
    url = new URL(/^https?:\/\//i.test(text) ? text : `https://${text}`);
  } catch {
    return null;
  }
  const host = url.hostname.replace(/^(?:www|m|music)\./, "");
  let candidate: string | null = null;
  if (host === "youtu.be") {
    candidate = url.pathname.split("/")[1] ?? null;
  } else if (host === "youtube.com" || host === "youtube-nocookie.com") {
    candidate = url.searchParams.get("v") ?? url.pathname.match(/^\/(?:embed|shorts|live)\/([^/]+)/)?.[1] ?? null;
  }
  return candidate && isVideoId(candidate) ? candidate : null;
}
