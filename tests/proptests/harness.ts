import assert from "node:assert/strict";
import process from "node:process";
import type { LyricLine, Track } from "@/lib/song";

const MASK_64 = (1n << 64n) - 1n;
const MASK_53 = (1n << 53n) - 1n;
const DEFAULT_SEED = 0x4d454c4f4445534bn; // "MELODESK"

let totalExecutedTrials = 0;

export function getTotalTrials(): number {
  return totalExecutedTrials;
}

export function resolveBaseSeed(): bigint {
  const raw = (process.env.PROPTEST_SEED ?? process.env.MELODESK_PROPTEST_SEED ?? "").trim();
  if (!raw) return DEFAULT_SEED;
  try {
    return BigInt(raw) & MASK_64;
  } catch {
    return DEFAULT_SEED;
  }
}

function fnv1a64(text: string): bigint {
  let hash = 0xcbf29ce484222325n;
  for (let i = 0; i < text.length; i += 1) {
    hash ^= BigInt(text.charCodeAt(i));
    hash = (hash * 0x100000001b3n) & MASK_64;
  }
  return hash;
}

function formatSeedHex(seed: bigint): string {
  return `0x${(seed & MASK_64).toString(16).padStart(16, "0")}`;
}

/** Deterministic SplitMix64 PRNG (BigInt 64-bit state, zero floating-point drift). */
export class SplitMix64 {
  private state: bigint;

  constructor(seed: bigint) {
    this.state = seed & MASK_64;
  }

  nextU64(): bigint {
    this.state = (this.state + 0x9e3779b97f4a7c15n) & MASK_64;
    let z = this.state;
    z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & MASK_64;
    z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & MASK_64;
    return (z ^ (z >> 31n)) & MASK_64;
  }

  nextU32(): number {
    return Number(this.nextU64() & 0xffffffffn);
  }

  float01(): number {
    return Number(this.nextU64() & MASK_53) / 9007199254740992;
  }

  bool(probability = 0.5): boolean {
    return this.float01() < probability;
  }

  int(min: number, max: number): number {
    if (max <= min) return min;
    const span = BigInt(max - min + 1);
    return min + Number(this.nextU64() % span);
  }

  float(min: number, max: number): number {
    return min + this.float01() * (max - min);
  }

  pick<T>(items: readonly T[]): T {
    if (items.length === 0) throw new Error("SplitMix64.pick called on empty array");
    return items[this.int(0, items.length - 1)];
  }

  weighted<T>(choices: readonly (readonly [number, () => T])[]): T {
    let total = 0;
    for (const [weight] of choices) total += weight;
    let cursor = this.float01() * total;
    for (const [weight, make] of choices) {
      cursor -= weight;
      if (cursor < 0) return make();
    }
    return choices[choices.length - 1][1]();
  }

  shuffle<T>(items: readonly T[]): T[] {
    const out = [...items];
    for (let i = out.length - 1; i > 0; i -= 1) {
      const j = this.int(0, i);
      [out[i], out[j]] = [out[j], out[i]];
    }
    return out;
  }

  string(alphabet: string, minLen: number, maxLen: number): string {
    const len = this.int(minLen, maxLen);
    let out = "";
    for (let i = 0; i < len; i += 1) {
      out += alphabet[this.int(0, alphabet.length - 1)];
    }
    return out;
  }

  array<T>(gen: () => T, minLen: number, maxLen: number): T[] {
    const len = this.int(minLen, maxLen);
    const out: T[] = [];
    for (let i = 0; i < len; i += 1) out.push(gen());
    return out;
  }
}

export type Shrink<T> = (value: T) => T[];

export function noShrink(): never[] {
  return [];
}

export function shrinkInt(n: number): number[] {
  if (!Number.isFinite(n)) return [0];
  const i = Math.trunc(n);
  if (i === 0) return [];
  const out: number[] = [0];
  if (i < 0) out.push(-i);
  let step = Math.trunc(i / 2);
  while (step !== 0) {
    const candidate = i - step;
    if (candidate !== i && !out.includes(candidate)) out.push(candidate);
    step = Math.trunc(step / 2);
  }
  const towardZero = i > 0 ? i - 1 : i + 1;
  if (!out.includes(towardZero)) out.push(towardZero);
  return out;
}

export function shrinkFloat(x: number): number[] {
  if (!Number.isFinite(x)) return [0, 1, -1];
  if (Object.is(x, -0)) return [0];
  if (x === 0) return [];
  const out: number[] = [0];
  if (x < 0) out.push(-x);
  const trunc = Math.trunc(x);
  if (trunc !== x && !out.includes(trunc)) out.push(trunc);
  const half = x / 2;
  if (Math.abs(half) < Math.abs(x) && Math.abs(half) > 1e-6 && !out.includes(half)) out.push(half);
  return out;
}

export function shrinkString(s: string): string[] {
  if (s.length === 0) return [];
  const out: string[] = [""];
  if (s.length > 1) {
    const mid = Math.floor(s.length / 2);
    out.push(s.slice(0, mid), s.slice(mid));
    for (let i = 0; i < s.length && out.length < 24; i += 1) {
      out.push(s.slice(0, i) + s.slice(i + 1));
    }
  }
  for (let i = 0; i < s.length && out.length < 32; i += 1) {
    const c = s[i];
    if (c !== "a" && c !== "0") {
      out.push(s.slice(0, i) + "a" + s.slice(i + 1));
    }
  }
  return Array.from(new Set(out)).filter((v) => v !== s);
}

export function shrinkArray<T>(arr: readonly T[], shrinkElem?: Shrink<T>): T[][] {
  if (arr.length === 0) return [];
  const out: T[][] = [[]];
  if (arr.length > 1) {
    const mid = Math.floor(arr.length / 2);
    out.push(arr.slice(0, mid), arr.slice(mid));
    for (let i = 0; i < arr.length && out.length < 32; i += 1) {
      out.push([...arr.slice(0, i), ...arr.slice(i + 1)]);
    }
  }
  if (shrinkElem) {
    for (let i = 0; i < arr.length && out.length < 48; i += 1) {
      for (const smaller of shrinkElem(arr[i]).slice(0, 3)) {
        const copy = [...arr];
        copy[i] = smaller;
        out.push(copy);
      }
    }
  }
  return out;
}

/** Shrinker specialized for stateful command sequences (`Op[]`). */
export function shrinkOps<Op>(ops: readonly Op[], shrinkOp?: Shrink<Op>): Op[][] {
  if (ops.length === 0) return [];
  const out: Op[][] = [];
  if (ops.length > 1) {
    const mid = Math.floor(ops.length / 2);
    out.push(ops.slice(0, mid), ops.slice(mid));
    if (ops.length > 4) {
      const q = Math.floor(ops.length / 4);
      out.push(ops.slice(0, ops.length - q), ops.slice(q));
    }
    for (let i = ops.length - 1; i >= 0 && out.length < 36; i -= 1) {
      out.push([...ops.slice(0, i), ...ops.slice(i + 1)]);
    }
  } else {
    out.push([]);
  }
  if (shrinkOp) {
    for (let i = 0; i < ops.length && out.length < 48; i += 1) {
      for (const smaller of shrinkOp(ops[i]).slice(0, 2)) {
        const copy = [...ops];
        copy[i] = smaller;
        out.push(copy);
      }
    }
  }
  return out;
}

export function formatValue(value: unknown): string {
  try {
    return JSON.stringify(
      value,
      (_key, val: unknown) => {
        if (typeof val === "bigint") return `${val.toString()}n`;
        if (typeof val === "number") {
          if (Number.isNaN(val)) return "NaN";
          if (val === Infinity) return "Infinity";
          if (val === -Infinity) return "-Infinity";
          if (Object.is(val, -0)) return "-0";
        }
        if (val === undefined) return "undefined";
        return val;
      },
      2,
    );
  } catch {
    return String(value);
  }
}

function scaleTrials(trials: number): number {
  const raw = process.env.PROPTEST_TRIALS_SCALE;
  if (!raw) return trials;
  const scale = Number(raw);
  if (!Number.isFinite(scale) || scale <= 0) return trials;
  return Math.max(1, Math.round(trials * scale));
}

function buildFailureMessage(
  name: string,
  baseSeed: bigint,
  propSeed: bigint,
  trial: number,
  shrinkSteps: number,
  original: unknown,
  minimal: unknown,
  err: unknown,
): string {
  const errMsg = err instanceof Error ? (err.stack ?? err.message) : String(err);
  return [
    `Property failed: "${name}"`,
    `  Base seed: ${formatSeedHex(baseSeed)} (repro: PROPTEST_SEED=${formatSeedHex(baseSeed)})`,
    `  Prop seed: ${formatSeedHex(propSeed)}`,
    `  Trial: ${trial} (shrunk in ${shrinkSteps} steps)`,
    `  Minimal counterexample: ${formatValue(minimal)}`,
    shrinkSteps > 0 ? `  Original counterexample: ${formatValue(original)}` : null,
    `  Error: ${errMsg}`,
  ]
    .filter((line): line is string => line !== null)
    .join("\n");
}

export function forall<T>(
  name: string,
  trials: number,
  gen: (rng: SplitMix64) => T,
  shrink: Shrink<T>,
  prop: (value: T, trial: number) => void,
): void {
  const baseSeed = resolveBaseSeed();
  const propSeed = (baseSeed ^ fnv1a64(name)) & MASK_64;
  const rng = new SplitMix64(propSeed);
  const count = scaleTrials(trials);

  for (let trial = 0; trial < count; trial += 1) {
    const sample = gen(rng);
    totalExecutedTrials += 1;
    try {
      prop(sample, trial);
    } catch (firstErr) {
      let best = sample;
      let bestErr: unknown = firstErr;
      let shrinkSteps = 0;
      const MAX_SHRINKS = 150;
      while (shrinkSteps < MAX_SHRINKS) {
        const candidates = shrink(best);
        let improved = false;
        for (const candidate of candidates) {
          try {
            prop(candidate, trial);
          } catch (candidateErr) {
            best = candidate;
            bestErr = candidateErr;
            shrinkSteps += 1;
            improved = true;
            break;
          }
        }
        if (!improved) break;
      }
      assert.fail(buildFailureMessage(name, baseSeed, propSeed, trial, shrinkSteps, sample, best, bestErr));
    }
  }
}

export async function forallAsync<T>(
  name: string,
  trials: number,
  gen: (rng: SplitMix64) => T,
  shrink: Shrink<T>,
  prop: (value: T, trial: number) => Promise<void>,
): Promise<void> {
  const baseSeed = resolveBaseSeed();
  const propSeed = (baseSeed ^ fnv1a64(name)) & MASK_64;
  const rng = new SplitMix64(propSeed);
  const count = scaleTrials(trials);

  for (let trial = 0; trial < count; trial += 1) {
    const sample = gen(rng);
    totalExecutedTrials += 1;
    try {
      await prop(sample, trial);
    } catch (firstErr) {
      let best = sample;
      let bestErr: unknown = firstErr;
      let shrinkSteps = 0;
      const MAX_SHRINKS = 80;
      while (shrinkSteps < MAX_SHRINKS) {
        const candidates = shrink(best);
        let improved = false;
        for (const candidate of candidates) {
          try {
            await prop(candidate, trial);
          } catch (candidateErr) {
            best = candidate;
            bestErr = candidateErr;
            shrinkSteps += 1;
            improved = true;
            break;
          }
        }
        if (!improved) break;
      }
      assert.fail(buildFailureMessage(name, baseSeed, propSeed, trial, shrinkSteps, sample, best, bestErr));
    }
  }
}

const VIDEO_ID_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-";
const BROWSE_PARAM_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_%=.-";
const SAMPLE_TITLES = [
  "밤양갱",
  "Ditto",
  "アイドル (Idol)",
  "Supernova",
  "Blinding Lights",
  "Love wins all",
  "Cruel Summer",
  "紅蓮華",
  "ETA",
  "Hype Boy",
];
const SAMPLE_ARTISTS = [
  "아이유 (IU)",
  "NewJeans",
  "YOASOBI",
  "aespa",
  "BIBI",
  "The Weeknd",
  "Synthion",
  "LiSA",
  "AKMU",
];

export const gens = {
  videoId(rng: SplitMix64): string {
    return rng.string(VIDEO_ID_CHARS, 11, 11);
  },

  videoIdPool(rng: SplitMix64, size: number): string[] {
    const set = new Set<string>();
    while (set.size < size) set.add(gens.videoId(rng));
    return [...set];
  },

  musicId(rng: SplitMix64, minLen = 2, maxLen = 28): string {
    return rng.string(VIDEO_ID_CHARS, minLen, maxLen);
  },

  browseParams(rng: SplitMix64, maxLen = 32): string {
    return rng.string(BROWSE_PARAM_CHARS, 0, maxLen);
  },

  track(rng: SplitMix64, pool?: readonly string[]): Track {
    const videoId = pool && pool.length > 0 ? rng.pick(pool) : gens.videoId(rng);
    const durationSec = rng.bool(0.2) ? null : rng.int(15, 600);
    const track: Track = {
      videoId,
      title: rng.pick(SAMPLE_TITLES) + (rng.bool(0.3) ? ` #${rng.int(1, 99)}` : ""),
      artist: rng.pick(SAMPLE_ARTISTS),
      durationSec,
    };
    if (rng.bool(0.4)) track.artTrack = rng.bool();
    return track;
  },

  uniqueTracks(rng: SplitMix64, minLen: number, maxLen: number, pool?: readonly string[]): Track[] {
    const target = rng.int(minLen, maxLen);
    const out: Track[] = [];
    const seen = new Set<string>();
    let guard = 0;
    while (out.length < target && guard < target * 10 + 10) {
      guard += 1;
      const t = gens.track(rng, pool);
      if (!seen.has(t.videoId)) {
        seen.add(t.videoId);
        out.push(t);
      }
    }
    return out;
  },

  adversarialNumber(rng: SplitMix64): number {
    return rng.weighted<number>([
      [1, () => NaN],
      [1, () => Infinity],
      [1, () => -Infinity],
      [1, () => -0],
      [1, () => 0],
      [2, () => rng.int(-500, 500)],
      [2, () => rng.float(-100, 100)],
      [1, () => rng.float(-1e9, 1e9)],
      [1, () => Number.MAX_SAFE_INTEGER],
    ]);
  },

  lyricText(rng: SplitMix64): string {
    const pieces = [
      "Hello World",
      "밤하늘의 별처럼",
      "君の名は",
      "カタカナとひらがな",
      "漢字とEnglish 123!",
      "[Chorus: All]",
      "[Verse 1: Solo]",
      "[00:05.00] nested tag",
      "[12:34.56] another tag",
      "la la… — ‘quoted’ “text”",
      "…",
      "a·b",
      "Fullwidth ＡＢＣ１２３",
      "Don't stop, believing!",
    ];
    return rng.pick(pieces) + (rng.bool(0.4) ? ` ${rng.int(0, 99)}` : "");
  },

  sortedLyricLines(rng: SplitMix64, minLen: number, maxLen: number): LyricLine[] {
    const count = rng.int(minLen, maxLen);
    const lines: LyricLine[] = [];
    let cursor = rng.bool(0.3) ? 0 : rng.int(0, 15_000);
    for (let i = 0; i < count; i += 1) {
      const step = rng.weighted<number>([
        [2, () => rng.int(10, 40)], // tight spacing (10ms-40ms)
        [5, () => rng.int(500, 4000)],
        [3, () => rng.int(4000, 15_000)], // interlude-inducing gap
      ]);
      if (i > 0) cursor += step;
      const startMs = Math.round(cursor / 10) * 10;
      const line: LyricLine = { startMs, text: gens.lyricText(rng) };
      if (rng.bool(0.35)) line.translation = `번역 ${gens.lyricText(rng)}`;
      lines.push(line);
    }
    for (let i = 0; i < lines.length; i += 1) {
      if (rng.bool(0.4)) {
        const nextStart = lines[i + 1]?.startMs ?? lines[i].startMs + rng.int(1000, 10_000);
        const span = nextStart - lines[i].startMs;
        if (span >= 20) {
          const endMs = lines[i].startMs + Math.round(rng.int(10, span) / 10) * 10;
          if (endMs > lines[i].startMs && endMs <= nextStart) {
            lines[i].endMs = endMs;
          }
        }
      }
    }
    return lines;
  },

  appPath(rng: SplitMix64): string {
    return rng.weighted<string>([
      [2, () => "/"],
      [2, () => "/explore"],
      [2, () => "/library"],
      [1, () => "/history"],
      [1, () => "/lyrics"],
      [2, () => `/search?q=${encodeURIComponent(rng.pick(SAMPLE_TITLES))}`],
      [2, () => `/album/MPREb_${gens.musicId(rng, 4, 12)}`],
      [2, () => `/artist/UC${gens.musicId(rng, 8, 16)}`],
      [2, () => `/playlist/PL${gens.musicId(rng, 6, 14)}`],
      [1, () => `/browse/FEmusic_${gens.musicId(rng, 3, 10)}`],
    ]);
  },
};
