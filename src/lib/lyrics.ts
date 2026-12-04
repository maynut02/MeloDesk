import type { LyricLine, Lyrics } from "./song";

/** 가사가 이 시간 이상 비면 간주 표시를 띄운다. */
const INTERLUDE_MIN_MS = 4000;

export type LyricPosition = {
  /** 현재 시각 이전에 시작한 마지막 줄. 첫 줄 전이면 -1. */
  index: number;
  /** index 줄이 아직 불리는 중인지. endMs가 지났으면 false. */
  live: boolean;
  /** 간주 중이면 다음에 올 줄의 인덱스, 아니면 null. */
  interludeBefore: number | null;
  /** 간주 진행률 0..1. */
  interludeProgress: number;
};

const sortedCache = new WeakMap<readonly LyricLine[], boolean>();

function isSortedByStartMs(lines: readonly LyricLine[]): boolean {
  const cached = sortedCache.get(lines);
  if (cached !== undefined) return cached;
  let sorted = true;
  for (let i = 1; i < lines.length; i += 1) {
    if (lines[i].startMs < lines[i - 1].startMs) {
      sorted = false;
      break;
    }
  }
  sortedCache.set(lines, sorted);
  return sorted;
}

/** 가사 줄 배열이 startMs 오름차순이 아니면 안정 정렬한 새 배열을 돌려준다. 이미 정렬되어 있으면 원본을 그대로 돌려준다. */
export function ensureSortedLines(lines: readonly LyricLine[]): readonly LyricLine[] {
  if (lines.length < 2 || isSortedByStartMs(lines)) return lines;
  const sorted = [...lines].sort((a, b) => a.startMs - b.startMs);
  sortedCache.set(sorted, true);
  return sorted;
}

/** startMs <= ms 인 마지막 줄의 인덱스. 정렬된 배열은 이진 탐색, 비정렬 입력도 안전하게 최대 startMs <= ms 줄을 찾는다. */
export function findLineIndex(lines: readonly LyricLine[], ms: number): number {
  if (!Number.isFinite(ms) || lines.length === 0) return -1;
  if (!isSortedByStartMs(lines)) {
    let bestIndex = -1;
    let bestStart = -Infinity;
    for (let i = 0; i < lines.length; i += 1) {
      const start = lines[i].startMs;
      if (start <= ms && start >= bestStart) {
        bestStart = start;
        bestIndex = i;
      }
    }
    return bestIndex;
  }
  let lo = 0;
  let hi = lines.length - 1;
  let found = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (lines[mid].startMs <= ms) {
      found = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return found;
}

/**
 * index 줄 바로 앞의 간주 구간. 곡 시작부터 첫 줄까지, 또는 이전 줄의 endMs부터
 * 이 줄까지가 INTERLUDE_MIN_MS 이상일 때만 반환한다.
 */
export function interludeGap(
  lines: readonly LyricLine[],
  index: number,
): { fromMs: number; toMs: number } | null {
  const line = lines[index];
  if (!line) return null;
  const fromMs = index === 0 ? 0 : lines[index - 1].endMs;
  if (fromMs === undefined || line.startMs - fromMs < INTERLUDE_MIN_MS) return null;
  return { fromMs, toMs: line.startMs };
}

export function locate(lines: readonly LyricLine[], ms: number): LyricPosition {
  const index = findLineIndex(lines, ms);
  const line = lines[index];
  if (line && (line.endMs === undefined || ms < line.endMs)) {
    return { index, live: true, interludeBefore: null, interludeProgress: 0 };
  }
  const gap = interludeGap(lines, index + 1);
  if (gap && ms >= gap.fromMs) {
    const progress = Math.min(1, (ms - gap.fromMs) / (gap.toMs - gap.fromMs));
    return { index, live: false, interludeBefore: index + 1, interludeProgress: progress };
  }
  return { index, live: false, interludeBefore: null, interludeProgress: 0 };
}

/**
 * `ms` 이후로 가사 위치(`index`, `live`, `interludeBefore`)가 처음 바뀌는 시각(ms).
 * 더 이상 바뀔 시각이 없으면 null이다.
 */
export function nextLyricCueMs(lines: readonly LyricLine[], ms: number): number | null {
  if (!Number.isFinite(ms) || lines.length === 0) return null;
  const index = findLineIndex(lines, ms);
  if (index === -1 && ms < 0 && interludeGap(lines, 0)) return 0;
  const current = lines[index];
  const next = lines[index + 1];
  let cue: number | null = null;
  if (current?.endMs !== undefined && current.endMs > ms) cue = current.endMs;
  if (next && next.startMs > ms && (cue === null || next.startMs < cue)) cue = next.startMs;
  return cue;
}

/**
 * 밀리초를 재생 시각 문자열로 바꾼다("m:ss", 1시간 이상이면 "h:mm:ss").
 * NaN·Infinity·음수는 안전하게 "0:00"으로 돌려준다.
 */
export function formatTime(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "0:00";
  const total = Math.floor(ms / 1000);
  const s = total % 60;
  if (total >= 3600) {
    const h = Math.floor(total / 3600);
    const m = Math.floor((total % 3600) / 60);
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  const m = Math.floor(total / 60);
  return s < 10 ? `${m}:0${s}` : `${m}:${s}`;
}

/**
 * 100분의 1초까지 적은 LRC 호환 시각 "분:초.xx". 가사의 시각을 손으로 맞추거나 LRC로 직렬화할 때 쓴다.
 * NaN·Infinity·음수는 안전하게 "0:00.00"으로 돌려준다.
 */
export function formatStamp(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "0:00.00";
  const cs = Math.round(ms / 10);
  const m = Math.floor(cs / 6000);
  return `${m}:${((cs % 6000) / 100).toFixed(2).padStart(5, "0")}`;
}

/** LRC 줄 맨 앞의 시각 표시 "[mm:ss.xx]". 한 줄에 여러 개가 붙을 수 있다. */
const LRC_TIME_TAG = /^\s*\[(\d+):(\d+(?:[.:]\d+)?)\]/;
/**
 * 풀어 놓은 가사의 최대 크기(글자 수). 한 줄에 시각을 여럿 붙이면 그 글이 시각 수만큼 되풀이되므로, 작은 LRC도 풀면 수억 자가 될 수 있다.
 * 실제 가사는 몇천 자다.
 */
const MAX_EXPANDED_LENGTH = 1_000_000;

/**
 * 시간이 붙은 LRC 가사를 줄 목록으로 바꾼다. 시각이 없는 줄([ar:…] 같은 머리말 포함)은 버린다.
 * - 글자 없이 시각만 있는 줄은 앞 줄이 끝난 시각으로 보고 앞 줄의 endMs로 쓴다(간주 표시가 여기서 생긴다).
 * - 같은 시각에 줄이 또 있으면 앞 줄의 번역으로 붙인다. LRCLIB 가사 중에는 원문 뒤에
 *   발음·번역을 같은 시각으로 한 번 더 적은 것이 있는데, 그대로 두면 한 줄이 둘로 나뉘어 번갈아 켜진다.
 * - 풀어 놓으면 터무니없이 커지는 글(MAX_EXPANDED_LENGTH)은 가사가 아닌 것으로 보고 빈 목록을 돌려준다.
 */
function parseLrc(lrc: string): LyricLine[] {
  const entries: { ms: number; text: string }[] = [];
  let expanded = 0;
  for (const raw of lrc.split(/\r?\n/)) {
    const times: number[] = [];
    let rest = raw;
    for (let match = LRC_TIME_TAG.exec(rest); match; match = LRC_TIME_TAG.exec(rest)) {
      const ms = Math.round(Number(match[1]) * 60_000 + Number(match[2].replace(":", ".")) * 1000);
      if (Number.isFinite(ms) && ms >= 0 && ms <= Number.MAX_SAFE_INTEGER) times.push(ms);
      rest = rest.slice(match[0].length);
    }
    const trimmed = rest.trim();
    const text = trimmed.startsWith("\u200B") && LRC_TIME_TAG.test(trimmed.slice(1)) ? trimmed.slice(1) : trimmed;
    expanded += times.length * text.length;
    if (expanded > MAX_EXPANDED_LENGTH) return [];
    for (const ms of times) entries.push({ ms, text });
  }
  // 정렬은 안정적이라 같은 시각끼리는 적힌 순서(원문이 먼저)가 지켜진다.
  entries.sort((a, b) => a.ms - b.ms);

  const lines: LyricLine[] = [];
  for (const { ms, text } of entries) {
    const previous = lines.at(-1);
    if (!text) {
      if (previous && previous.endMs === undefined && ms > previous.startMs) previous.endMs = ms;
    } else if (previous?.startMs === ms) {
      previous.translation = previous.translation ? `${previous.translation} / ${text}` : text;
    } else {
      lines.push({ startMs: ms, text });
    }
  }
  sortedCache.set(lines, true);
  return lines;
}

/** 표준 LRC 메타데이터 머리말 줄("[ti:...]", "[ar:...]" 등). "[Chorus: All]" 같은 가사 구간 표기는 유지한다. */
const LRC_HEADER = /^\[(?:ti|ar|al|au|by|offset|re|ve|length|la):.*\]$/i;

/**
 * 붙여 넣은 글을 시각 없는 가사의 줄로 나눈다. LRC 머리말은 버리고, 줄 앞에 시각 표시가 붙어 있으면 뗀다.
 * 빈 줄은 줄로 두지 않되, 빈 줄 뒤에 온 줄은 새 연의 첫 줄로 적는다(stanza). 첫 줄 앞의 빈 줄은 연을 나누지 않는다.
 */
function unsyncedLines(text: string): LyricLine[] {
  const lines: LyricLine[] = [];
  let gap = false;
  for (const raw of text.split(/\r?\n/)) {
    let rest = raw;
    for (let match = LRC_TIME_TAG.exec(rest); match; match = LRC_TIME_TAG.exec(rest)) rest = rest.slice(match[0].length);
    rest = rest.trim();
    if (!rest) {
      gap = true;
    } else if (!LRC_HEADER.test(rest)) {
      lines.push(gap && lines.length > 0 ? { startMs: 0, text: rest, stanza: true } : { startMs: 0, text: rest });
      gap = false;
    }
  }
  return lines;
}

/** 붙여 넣은 글의 가사 줄(글자만). 시각을 손으로 맞출 때 쓴다. 맞춘 가사는 간격을 시각으로 알 수 있어 연을 따로 적지 않는다. */
export function plainLyricLines(text: string): string[] {
  return unsyncedLines(text).map((line) => line.text);
}

/** 가사의 글만 한 줄씩 적는다. 연 사이에는 빈 줄을 둔다(unsyncedLines가 같은 줄 목록으로 되읽는다. 번역은 적지 않는다). */
export function formatPlainLyrics(lines: readonly LyricLine[]): string {
  return lines.map((line, index) => (line.stanza && index > 0 ? `\n${line.text}` : line.text)).join("\n");
}

/**
 * 직접 넣은 글이나 LRCLIB 기록을 가사로 읽는다. 시간이 붙은 가사(`lrc`)에 [분:초.xx]가 붙은 줄이 있으면 그것을 쓰고,
 * 하나도 없으면 시각 없는 가사(`plain`)를 줄마다 나눠 쓴다. 직접 넣은 글은 둘에 같은 글을 넣는다. 가사가 없으면 줄이 비어 있다.
 */
export function readLyricsText(lrc: string, plain = lrc): Lyrics {
  const timed = parseLrc(lrc);
  if (timed.length > 0) return { synced: true, lines: timed };
  return { synced: false, lines: unsyncedLines(plain) };
}

function sanitizeLrcLine(text: string): string {
  const singleLine = text.replace(/[\r\n]+/g, " ").trim();
  return LRC_TIME_TAG.test(singleLine) ? `\u200B${singleLine}` : singleLine;
}

/**
 * 줄 목록을 LRC 글로 적는다(parseLrc가 같은 줄 목록으로 되읽는다). 번역은 같은 시각의 줄로, 줄이 끝난 시각은 글자 없는 줄로 적는다.
 * 시각은 100분의 1초 단위이며, 인접한 줄이 같은 10ms 슬롯으로 겹치면 10ms씩 뒤로 밀어 번역으로 합쳐지지 않게 보장한다.
 */
export function formatLrc(lines: readonly LyricLine[]): string {
  const tag = (ms: number) => `[${formatStamp(ms).padStart(8, "0")}]`;
  const out: string[] = [];
  let lastCs = -1;
  for (const line of lines) {
    const rawCs = Number.isFinite(line.startMs) && line.startMs > 0 ? Math.round(line.startMs / 10) : 0;
    const cs = rawCs <= lastCs ? lastCs + 1 : rawCs;
    lastCs = cs;
    const startMs = cs * 10;
    out.push(`${tag(startMs)} ${sanitizeLrcLine(line.text)}`);
    if (line.translation) out.push(`${tag(startMs)} ${sanitizeLrcLine(line.translation)}`);
    if (line.endMs !== undefined && Number.isFinite(line.endMs)) {
      const endCs = Math.round(Math.max(0, line.endMs) / 10);
      if (endCs > cs) out.push(tag(endCs * 10));
    }
  }
  return out.join("\n");
}

const MATCH_KEY_STRIP = /[\s\p{P}\p{S}]+/gu;
const MATCH_KEY_BUF_MAX = 256;
const matchKeyBuf: number[] = new Array<number>(MATCH_KEY_BUF_MAX);

/**
 * 두 줄의 글이 같은 가사인지 견줄 때 쓰는 글. 출처마다 다른 띄어쓰기·문장 부호·대소문자·전각 글자를 뺀다.
 * 부호만 있는 줄("…")은 다 빠져 버리므로 글 그대로 견준다.
 * ASCII·한글 완성형·가나·CJK 통합 한자·공통 구두점만으로 이루어진 일반 가사는 NFKC/정규식 없이 단일 패스로 처리한다.
 */
function matchKey(text: string): string {
  const len = text.length;
  if (len === 0) return "";
  if (len <= MATCH_KEY_BUF_MAX) {
    let n = 0;
    let changed = false;
    for (let i = 0; i < len; i += 1) {
      const c = text.charCodeAt(i);
      if (c < 0x80) {
        if ((c >= 0x61 && c <= 0x7a) || (c >= 0x30 && c <= 0x39)) {
          matchKeyBuf[n++] = c;
          continue;
        }
        if (c >= 0x41 && c <= 0x5a) {
          matchKeyBuf[n++] = c | 32;
          changed = true;
          continue;
        }
        if ((c >= 0x20 && c <= 0x7e) || (c >= 0x09 && c <= 0x0d)) {
          changed = true;
          continue;
        }
      } else if (
        (c >= 0xac00 && c <= 0xd7a3) ||
        (c >= 0x4e00 && c <= 0x9fff) ||
        (c >= 0x3041 && c <= 0x3096) ||
        (c >= 0x30a1 && c <= 0x30fa)
      ) {
        matchKeyBuf[n++] = c;
        continue;
      } else if (
        c === 0x00b7 ||
        c === 0x2013 ||
        c === 0x2014 ||
        c === 0x2018 ||
        c === 0x2019 ||
        c === 0x201c ||
        c === 0x201d ||
        c === 0x2026 ||
        (c >= 0x3000 && c <= 0x3002) ||
        (c >= 0x3008 && c <= 0x3011) ||
        (c >= 0x3014 && c <= 0x301f)
      ) {
        changed = true;
        continue;
      }
      return text.normalize("NFKC").toLowerCase().replace(MATCH_KEY_STRIP, "") || text.trim();
    }
    if (!changed) return text;
    if (n === 0) return text.trim();
    return String.fromCharCode(...matchKeyBuf.slice(0, n));
  }
  return text.normalize("NFKC").toLowerCase().replace(MATCH_KEY_STRIP, "") || text.trim();
}

/**
 * 가사를 바꿀 때 바꾸기 전 가사(`from`)의 번역을 새 가사(`to`)의 글이 같은 줄에 옮겨 붙인다. `carried`는 번역이 붙은 줄 수다.
 * - 같은 글이 여러 번 나오면(후렴) 나온 차례대로 짝짓는다. 번역이 없던 차례는 새 가사에서도 비워 두어, 같은 가사를 다시 저장해도 달라지지 않는다.
 *   새 가사에 더 많이 나오면 넘치는 줄에는 마지막으로 붙어 있던 번역을 다시 쓴다.
 * - 새 가사에 번역이 하나라도 있으면 그 번역이 가사와 함께 온 것이므로 아무것도 옮기지 않는다(번역을 지운 줄에 옛 번역이 되살아나지 않는다).
 */
export function carryTranslations(from: readonly LyricLine[], to: LyricLine[]): { lines: LyricLine[]; carried: number } {
  if (!from.some((line) => line.translation) || to.some((line) => line.translation)) return { lines: to, carried: 0 };

  /** 글마다, 바꾸기 전 가사에 나온 차례대로의 번역. 번역이 없던 줄도 한 자리를 차지한다. */
  const known = new Map<string, (string | undefined)[]>();
  for (const line of from) {
    const key = matchKey(line.text);
    const found = known.get(key);
    if (found) found.push(line.translation);
    else known.set(key, [line.translation]);
  }

  /** 글마다 새 가사에서 지금까지 나온 횟수 */
  const seen = new Map<string, number>();
  let carried = 0;
  const lines = to.map((line): LyricLine => {
    const key = matchKey(line.text);
    const found = known.get(key);
    if (!found) return line;
    const at = seen.get(key) ?? 0;
    seen.set(key, at + 1);
    const translation = at < found.length ? found[at] : found.findLast((text) => text);
    if (!translation) return line;
    carried += 1;
    return { ...line, translation };
  });
  return { lines, carried };
}

/** 가사 전체의 시각을 한 번에 옮길 수 있는 한계(ms). 이보다 크게 어긋난 가사는 다른 곡의 것이다. */
export const MAX_SHIFT_MS = 600_000;
