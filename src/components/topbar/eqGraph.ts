import type { EqBands } from "@/lib/settings";

export const EQ_SVG_WIDTH = 284;
export const EQ_SVG_HEIGHT = 148;
export const EQ_PLOT_LEFT = 22;
export const EQ_PLOT_RIGHT = 276;
export const EQ_PLOT_TOP = 16;
export const EQ_PLOT_MID = 74;
export const EQ_PLOT_BOTTOM = 132;
export const EQ_HALF_HEIGHT = EQ_PLOT_MID - EQ_PLOT_TOP;
export const EQ_MAX_DB = 12;
export const EQ_STEP_DB = 0.5;
export const EQ_BAND_XS: readonly number[] = [42, 97, 152, 207, 262];

export type EqPoint = {
  readonly x: number;
  readonly y: number;
};

/** dB 값(-12..+12)을 0.5dB 단위로 반올림·고정한다. 비유한 값은 0으로 정규화한다. */
export function clampEqDb(value: number): number {
  if (!Number.isFinite(value)) return 0;
  const clamped = Math.max(-EQ_MAX_DB, Math.min(EQ_MAX_DB, value));
  const snapped = Math.round(clamped / EQ_STEP_DB) * EQ_STEP_DB;
  return snapped === 0 ? 0 : snapped;
}

/** dB 값(-12..+12)을 SVG Y 좌표(16..132)로 변환한다. */
export function eqGainToY(db: number): number {
  const safe = clampEqDb(db);
  return EQ_PLOT_MID - (safe / EQ_MAX_DB) * EQ_HALF_HEIGHT;
}

/** SVG Y 좌표를 가장 가까운 0.5dB 스텝(-12..+12)으로 변환한다. */
export function eqYToGain(y: number): number {
  if (!Number.isFinite(y)) return 0;
  const ratio = (EQ_PLOT_MID - y) / EQ_HALF_HEIGHT;
  return clampEqDb(ratio * EQ_MAX_DB);
}

/** SVG X 좌표에서 가장 가까운 밴드 인덱스(0..4)를 찾는다. */
export function eqNearestBand(x: number): number {
  if (!Number.isFinite(x)) return 0;
  let best = 0;
  let bestDist = Math.abs(x - EQ_BAND_XS[0]);
  for (let i = 1; i < EQ_BAND_XS.length; i += 1) {
    const dist = Math.abs(x - EQ_BAND_XS[i]);
    if (dist < bestDist) {
      best = i;
      bestDist = dist;
    }
  }
  return best;
}

function fmt(n: number): string {
  return Number(n.toFixed(2)).toString();
}

/**
 * Fritsch–Carlson 단조 3차 에르미트(Monotone Cubic Hermite) 스플라인으로 5밴드 응답 곡선을 생성한다.
 * 인접 밴드가 극단적(예: +12dB ↔ −12dB)으로 꺾여도 곡선이 그래프 상하한을 오버슈트하지 않는다.
 */
export function buildEqSplinePaths(bands: EqBands): {
  points: readonly EqPoint[];
  linePath: string;
  areaPath: string;
} {
  const points: EqPoint[] = EQ_BAND_XS.map((x, idx) => ({
    x,
    y: eqGainToY(bands[idx] ?? 0),
  }));

  const n = points.length;
  const dx = new Array<number>(n - 1);
  const slopes = new Array<number>(n - 1);
  for (let i = 0; i < n - 1; i += 1) {
    dx[i] = points[i + 1].x - points[i].x;
    slopes[i] = (points[i + 1].y - points[i].y) / dx[i];
  }

  const tangents = new Array<number>(n).fill(0);
  tangents[0] = slopes[0];
  tangents[n - 1] = slopes[n - 2];
  for (let i = 1; i < n - 1; i += 1) {
    if (slopes[i - 1] * slopes[i] <= 0) {
      tangents[i] = 0;
    } else {
      tangents[i] = (slopes[i - 1] + slopes[i]) * 0.5;
    }
  }

  // Fritsch–Carlson 단조성 보정: alpha^2 + beta^2 <= 9
  for (let i = 0; i < n - 1; i += 1) {
    if (Math.abs(slopes[i]) < 1e-9) {
      tangents[i] = 0;
      tangents[i + 1] = 0;
    } else {
      const alpha = tangents[i] / slopes[i];
      const beta = tangents[i + 1] / slopes[i];
      const magSq = alpha * alpha + beta * beta;
      if (magSq > 9) {
        const scale = 3 / Math.sqrt(magSq);
        tangents[i] = scale * alpha * slopes[i];
        tangents[i + 1] = scale * beta * slopes[i];
      }
    }
  }

  const segs: string[] = [`M ${fmt(EQ_PLOT_LEFT)} ${fmt(points[0].y)}`, `L ${fmt(points[0].x)} ${fmt(points[0].y)}`];
  for (let i = 0; i < n - 1; i += 1) {
    const h = dx[i];
    const cp1x = points[i].x + h / 3;
    const cp1y = points[i].y + (tangents[i] * h) / 3;
    const cp2x = points[i + 1].x - h / 3;
    const cp2y = points[i + 1].y - (tangents[i + 1] * h) / 3;
    segs.push(
      `C ${fmt(cp1x)} ${fmt(cp1y)}, ${fmt(cp2x)} ${fmt(cp2y)}, ${fmt(points[i + 1].x)} ${fmt(points[i + 1].y)}`,
    );
  }
  segs.push(`L ${fmt(EQ_PLOT_RIGHT)} ${fmt(points[n - 1].y)}`);

  const linePath = segs.join(" ");
  const areaPath = `${linePath} L ${fmt(EQ_PLOT_RIGHT)} ${fmt(EQ_PLOT_BOTTOM)} L ${fmt(EQ_PLOT_LEFT)} ${fmt(EQ_PLOT_BOTTOM)} Z`;
  return { points, linePath, areaPath };
}
