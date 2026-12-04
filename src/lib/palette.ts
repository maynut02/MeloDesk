export type Rgb = readonly [number, number, number];

export type BackdropColors = {
  base: string;
  blobs: string[];
  /** 메뉴·대화상자 바탕. 페이지 배경과 같은 색상으로 한 단계 밝게 띄워 경계가 보이게 한다. */
  surface: string;
};

/** 아트에서 센 색 하나: 비슷한 색끼리 묶은 평균색과 그 색이 차지한 넓이(0~1). */
export type Swatch = { rgb: Rgb; share: number };

/** 색을 셀 때 줄여 그리는 한 변의 픽셀 수. */
const SAMPLE_SIZE = 48;
/** 이 거리(RGB 유클리드)보다 가까운 색은 같은 색으로 보고 건너뛴다. */
const MIN_COLOR_DISTANCE = 56;
const MIN_COLOR_DISTANCE_SQ = MIN_COLOR_DISTANCE * MIN_COLOR_DISTANCE;
/** 배경에 까는 번진 원의 수(Backdrop의 --c1~--c4) */
const BLOB_COUNT = 4;
/** 최근 추출한 앨범아트 팔레트 캐시 상한(LRU) */
const MAX_SWATCH_CACHE = 64;
/** RGB 각 16단계(4비트) 양자화 버킷 수 */
const BUCKET_COUNT = 4096;

const bucketN = new Uint16Array(BUCKET_COUNT);
const bucketR = new Uint32Array(BUCKET_COUNT);
const bucketG = new Uint32Array(BUCKET_COUNT);
const bucketB = new Uint32Array(BUCKET_COUNT);
const touchedBuckets = new Uint16Array(BUCKET_COUNT);

const swatchCache = new Map<string, Swatch[]>();
const inFlightSwatches = new Map<string, Promise<Swatch[]>>();
const backdropColorCache = new WeakMap<readonly Swatch[], BackdropColors>();
let sampleCtx: CanvasRenderingContext2D | null = null;

function getSampleContext(): CanvasRenderingContext2D {
  if (!sampleCtx) {
    const canvas = document.createElement("canvas");
    canvas.width = SAMPLE_SIZE;
    canvas.height = SAMPLE_SIZE;
    sampleCtx = canvas.getContext("2d", { willReadFrequently: true });
    if (!sampleCtx) throw new Error("canvas 2D 컨텍스트를 만들 수 없습니다.");
  }
  return sampleCtx;
}

function loadImage(src: string): Promise<HTMLImageElement> {
  const { promise, resolve, reject } = Promise.withResolvers<HTMLImageElement>();
  const img = new Image();
  img.crossOrigin = "anonymous";
  img.decoding = "async";
  img.onload = () => {
    img.onload = null;
    img.onerror = null;
    resolve(img);
  };
  img.onerror = () => {
    img.onload = null;
    img.onerror = null;
    reject(new Error(`이미지를 불러오지 못했습니다: ${src}`));
  };
  img.src = src;
  return promise;
}

function rgbToHsl([r, g, b]: Rgb): [number, number, number] {
  const rn = r / 255;
  const gn = g / 255;
  const bn = b / 255;
  const max = Math.max(rn, gn, bn);
  const min = Math.min(rn, gn, bn);
  const l = (max + min) / 2;
  if (max === min) return [0, 0, l];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  let h: number;
  if (max === rn) h = (gn - bn) / d + (gn < bn ? 6 : 0);
  else if (max === gn) h = (bn - rn) / d + 2;
  else h = (rn - gn) / d + 4;
  return [h / 6, s, l];
}

function srgbToLinear(channel: number): number {
  const v = channel / 255;
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
}

/** https://bottosson.github.io/posts/oklab/ 의 sRGB → OKLab 변환을 극좌표(밝기·진하기·색상)로 바꾼다. */
function rgbToOklch(rgb: Rgb): { l: number; c: number; h: number } {
  const r = srgbToLinear(rgb[0]);
  const g = srgbToLinear(rgb[1]);
  const b = srgbToLinear(rgb[2]);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  const okA = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const okB = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  return {
    l: 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    c: Math.hypot(okA, okB),
    h: ((Math.atan2(okB, okA) * 180) / Math.PI + 360) % 360,
  };
}

/** 비슷한 색(RGB 각 16단계)끼리 묶어 평균색과 넓이를 센다. 첫 등장 순서를 보존해 정렬 동점 결과도 동일하다. */
function countSwatches(data: Uint8ClampedArray): Swatch[] {
  let touchedCount = 0;
  for (let i = 0; i < data.length; i += 4) {
    const r = data[i];
    const g = data[i + 1];
    const b = data[i + 2];
    const key = ((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4);
    if (bucketN[key] === 0) touchedBuckets[touchedCount++] = key;
    bucketN[key] += 1;
    bucketR[key] += r;
    bucketG[key] += g;
    bucketB[key] += b;
  }
  const total = data.length / 4;
  const swatches = new Array<Swatch>(touchedCount);
  for (let i = 0; i < touchedCount; i++) {
    const key = touchedBuckets[i];
    const n = bucketN[key];
    swatches[i] = { rgb: [bucketR[key] / n, bucketG[key] / n, bucketB[key] / n], share: n / total };
    bucketN[key] = 0;
    bucketR[key] = 0;
    bucketG[key] = 0;
    bucketB[key] = 0;
  }
  return swatches;
}

/** 거의 검정·흰색인 여백 색은 배경 분위기를 흐리므로 비중을 낮춘다. */
function extremesWeight(rgb: Rgb): number {
  const [, , l] = rgbToHsl(rgb);
  return l < 0.08 || l > 0.94 ? 0.2 : 1;
}

/** 빈 스와치 목록이 들어와도 안전하게 중립 배경색을 만든다. */
const FALLBACK_RGB: Rgb = [64, 64, 72];

/** 점수가 높은 색부터 이미 고른 색과 충분히 다른 것만 count개 고른다. 모자라면 앞의 색을 되풀이한다. */
function pickDistinct(swatches: readonly Swatch[], score: (swatch: Swatch) => number, count: number): Rgb[] {
  if (count <= 0) return [];
  if (swatches.length === 0) return Array.from({ length: count }, () => FALLBACK_RGB);
  const ranked = swatches.map((swatch) => ({ rgb: swatch.rgb, score: score(swatch) })).sort((a, b) => b.score - a.score);
  const picked: Rgb[] = [];
  for (const { rgb } of ranked) {
    let distinct = true;
    for (let i = 0; i < picked.length; i++) {
      const p = picked[i];
      const dr = p[0] - rgb[0];
      const dg = p[1] - rgb[1];
      const db = p[2] - rgb[2];
      if (dr * dr + dg * dg + db * db <= MIN_COLOR_DISTANCE_SQ) {
        distinct = false;
        break;
      }
    }
    if (distinct) picked.push(rgb);
    if (picked.length === count) break;
  }
  if (picked.length === 0) picked.push(FALLBACK_RGB);
  for (let i = 0; picked.length < count; i++) picked.push(picked[i]);
  return picked;
}

/** 넓게 쓰였고 채도가 높은 색부터 */
function byArea({ rgb, share }: Swatch): number {
  const [, s] = rgbToHsl(rgb);
  return share * (0.35 + s) * extremesWeight(rgb);
}

async function sampleSwatches(sources: readonly string[]): Promise<Swatch[]> {
  let img: HTMLImageElement | null = null;
  for (const src of sources) {
    try {
      img = await loadImage(src);
      break;
    } catch {
      // 다음 후보로 넘어간다. maxresdefault는 영상에 따라 없을 수 있다.
    }
  }
  if (!img) throw new Error("앨범아트를 불러오지 못했습니다.");

  const side = Math.min(img.naturalWidth, img.naturalHeight);
  const ctx = getSampleContext();
  ctx.clearRect(0, 0, SAMPLE_SIZE, SAMPLE_SIZE);
  ctx.drawImage(
    img,
    (img.naturalWidth - side) / 2,
    (img.naturalHeight - side) / 2,
    side,
    side,
    0,
    0,
    SAMPLE_SIZE,
    SAMPLE_SIZE,
  );
  return countSwatches(ctx.getImageData(0, 0, SAMPLE_SIZE, SAMPLE_SIZE).data);
}

/**
 * 후보 URL을 차례로 시도해 처음 불러온 이미지의 가운데 정사각형에서 색을 센다.
 * YouTube 썸네일은 정사각형 앨범아트 양옆을 단색으로 채운 16:9 이미지라 가운데만 쓴다.
 */
export function extractSwatches(sources: readonly string[]): Promise<Swatch[]> {
  const key = sources.join("\0");
  const cached = swatchCache.get(key);
  if (cached) {
    swatchCache.delete(key);
    swatchCache.set(key, cached);
    return Promise.resolve(cached);
  }
  const existing = inFlightSwatches.get(key);
  if (existing) return existing;

  const task = sampleSwatches(sources)
    .then((swatches) => {
      swatchCache.delete(key);
      swatchCache.set(key, swatches);
      if (swatchCache.size > MAX_SWATCH_CACHE) {
        const oldest = swatchCache.keys().next().value;
        if (oldest !== undefined) swatchCache.delete(oldest);
      }
      return swatches;
    })
    .finally(() => {
      if (inFlightSwatches.get(key) === task) inFlightSwatches.delete(key);
    });
  inFlightSwatches.set(key, task);
  return task;
}

type Tone = { l: number; c: number; h: number };

/** 번진 원의 밝기는 이 범위로 맞춘다. */
const MIN_L = 0.3;
const MAX_L = 0.5;
/** 진하기를 올려도 이 값을 넘지 않게 해 형광색이 되지 않게 한다. */
const MAX_C = 0.14;
/** 바닥색은 첫 번째 색을 이 밝기까지 어둡게 하고 진하기를 줄여 쓴다. */
const BASE_L = 0.22;
const BASE_MAX_C = 0.064;

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

function oklch({ l, c, h }: Tone): string {
  return `oklch(${(l * 100).toFixed(1)}% ${c.toFixed(4)} ${h.toFixed(1)})`;
}

/** 아트 색을 배경 밝기로 누른다. */
function toTone(rgb: Rgb): Tone {
  const { l, c, h } = rgbToOklch(rgb);
  return { l: clamp(l, MIN_L, MAX_L), c: Math.min(c, MAX_C), h };
}

/** 메뉴·대화상자 바탕은 바닥색보다 이만큼 밝고 이만큼 불투명하다. */
const SURFACE_LIFT = 0.12;
const SURFACE_ALPHA = 0.82;
const SURFACE_MAX_C = 0.05;

/**
 * 흰 글씨가 잘 읽히도록 넓게 쓰인 아트 색을 골라 OKLCH(사람 눈 기준 밝기·진하기·색상)에서 밝기만 눌러 배경용 색으로 바꾼다.
 * 첫 번째 색을 더 어둡게 해 바닥색으로, 그보다 한 단계 밝게 해 메뉴·대화상자 바탕으로 쓴다.
 */
export function toBackdropColors(swatches: readonly Swatch[]): BackdropColors {
  const cached = backdropColorCache.get(swatches);
  if (cached) return cached;
  const tones = pickDistinct(swatches, byArea, BLOB_COUNT).map(toTone);
  const [first] = tones;
  const surface = { l: BASE_L + SURFACE_LIFT, c: Math.min(first.c * 0.6, SURFACE_MAX_C), h: first.h };
  const colors: BackdropColors = {
    base: oklch({ l: BASE_L, c: Math.min(first.c * 0.8, BASE_MAX_C), h: first.h }),
    blobs: tones.map(oklch),
    surface: `oklch(${(surface.l * 100).toFixed(1)}% ${surface.c.toFixed(4)} ${surface.h.toFixed(1)} / ${SURFACE_ALPHA})`,
  };
  backdropColorCache.set(swatches, colors);
  return colors;
}
