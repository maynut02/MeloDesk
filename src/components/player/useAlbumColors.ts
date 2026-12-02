import { useEffect, useState } from "react";
import { extractSwatches, toBackdropColors, type BackdropColors } from "@/lib/palette";
import { thumbnailUrls } from "@/lib/youtube";

/** 세션 내 재방문·반복 재생 곡의 팔레트 재계산(이미지 디코드·canvas getImageData)을 피하기 위한 유한 LRU 캐시 */
const COLOR_CACHE_MAX = 64;
const colorCache = new Map<string, BackdropColors>();

function readCachedColors(videoId: string): BackdropColors | undefined {
  const hit = colorCache.get(videoId);
  if (!hit) return undefined;
  colorCache.delete(videoId);
  colorCache.set(videoId, hit);
  return hit;
}

function writeCachedColors(videoId: string, colors: BackdropColors): void {
  if (colorCache.has(videoId)) colorCache.delete(videoId);
  else if (colorCache.size >= COLOR_CACHE_MAX) {
    const oldest = colorCache.keys().next().value;
    if (oldest !== undefined) colorCache.delete(oldest);
  }
  colorCache.set(videoId, colors);
}

/** 곡의 앨범아트에서 배경 색을 뽑는다. 뽑기 전과 실패했을 때는 null이다. */
export function useAlbumColors(videoId: string): BackdropColors | null {
  const [colors, setColors] = useState<BackdropColors | null>(() => (videoId ? (colorCache.get(videoId) ?? null) : null));
  const [trackedId, setTrackedId] = useState(videoId);
  if (trackedId !== videoId) {
    setTrackedId(videoId);
    // 렌더 단계에서는 캐시를 읽기만 한다(LRU 갱신은 effect에서 수행).
    if (!videoId) setColors(null);
    else {
      const hit = colorCache.get(videoId);
      if (hit) setColors(hit);
    }
  }

  useEffect(() => {
    if (!videoId) return;
    let cancelled = false;
    const cached = readCachedColors(videoId);
    if (cached) {
      // 이전 취소된 추출이 렌더와 effect 사이에 캐시를 채운 경우에도 반드시 상태를 동기화한다.
      // 이미 렌더에서 같은 캐시 객체를 반영했다면 React가 Object.is로 재렌더를 건너뛴다.
      void Promise.resolve(cached).then((palette) => {
        if (!cancelled) setColors(palette);
      });
      return () => {
        cancelled = true;
      };
    }
    extractSwatches(thumbnailUrls(videoId))
      .then((next) => {
        const palette = toBackdropColors(next);
        writeCachedColors(videoId, palette);
        if (!cancelled) setColors(palette);
      })
      .catch((error: Error) => {
        // 색을 못 뽑아도 기본 배경으로 재생은 계속된다. 앞 곡의 색이 남지 않게 지운다.
        console.warn(`배경색 추출 실패: ${error.message}`);
        if (!cancelled) setColors(null);
      });
    return () => {
      cancelled = true;
    };
  }, [videoId]);

  // 곡이 바뀌면 새 색을 뽑기 전까지는 앞 곡의 색을 그대로 둔다(기본 색으로 깜빡이지 않게).
  return colors;
}
