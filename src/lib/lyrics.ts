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
 * 100분의 1초까지 적은 화면 표시용 시각 "분:초.xx". 파일에는 formatLrc가 밀리초까지 적는다.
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
export const MAX_MANUAL_CHARACTERS = 200_000;
export const MAX_LYRIC_MS = 86_400_000;
/**
 * 풀어 놓은 가사의 최대 크기(글자 수). 한 줄에 시각을 여럿 붙이면 그 글이 시각 수만큼 되풀이되므로, 작은 LRC도 풀면 수억 자가 될 수 있다.
 * 실제 가사는 몇천 자다.
 */
const MAX_EXPANDED_LENGTH = 1_000_000;
export const MAX_LYRIC_LINES = 5_000;
const PLAIN_HEADER = "[MeloDesk TXT v1]";
const TRANSLATION_PREFIX = "↳ ";
const LIMIT_MESSAGE = "가사가 너무 깁니다. 일반 가사는 5,000줄, LRC는 번역과 간주를 포함해 시각 표기 5,000개까지 가능합니다.";

function characterCount(text: string): number {
  let count = 0;
  for (let i = 0; i < text.length; i += text.codePointAt(i)! > 0xffff ? 2 : 1) count++;
  return count;
}

/**
 * 시간이 붙은 LRC 가사를 줄 목록으로 바꾼다. 시각이 없는 줄([ar:…] 같은 머리말 포함)은 버린다.
 * - 글자 없이 시각만 있는 줄은 앞 줄이 끝난 시각으로 보고 앞 줄의 endMs로 쓴다(간주 표시가 여기서 생긴다).
 * - 같은 시각에 줄이 또 있으면 앞 줄의 번역으로 붙인다. LRCLIB 가사 중에는 원문 뒤에
 *   발음·번역을 같은 시각으로 한 번 더 적은 것이 있는데, 그대로 두면 한 줄이 둘로 나뉘어 번갈아 켜진다.
 * - 크기 초과는 시각 없는 가사와 구분한다. 원문을 일반 가사로 다시 읽으면 싱크가 사라진다.
 */
function parseLrc(lrc: string, strict: boolean): LyricLine[] {
  const entries: { ms: number; text: string }[] = [];
  let expanded = 0;
  for (const raw of lrc.split(/\r?\n/)) {
    const times: number[] = [];
    let rest = raw;
    for (let match = LRC_TIME_TAG.exec(rest); match; match = LRC_TIME_TAG.exec(rest)) {
      if (entries.length + times.length >= MAX_LYRIC_LINES) throw new Error(LIMIT_MESSAGE);
      const [seconds, fraction = ""] = match[2].split(/[.:]/);
      const ms = Number(match[1]) * 60_000 + Number(seconds) * 1000
        + Math.round(Number(fraction.slice(0, 4).padEnd(4, "0")) / 10);
      if (strict && ms > MAX_LYRIC_MS) throw new Error("가사 시각은 24시간을 넘을 수 없습니다.");
      if (Number.isFinite(ms) && ms >= 0 && ms <= Number.MAX_SAFE_INTEGER) times.push(ms);
      rest = rest.slice(match[0].length);
    }
    if (times.length === 0) continue;
    const trimmed = rest.trim();
    const text = trimmed.startsWith("\u200B") && (trimmed.startsWith("\u200B\u200B") || LRC_TIME_TAG.test(trimmed.slice(1)))
      ? trimmed.slice(1) : trimmed;
    expanded += times.length * Math.max(1, characterCount(text));
    if (expanded > MAX_EXPANDED_LENGTH) throw new Error(LIMIT_MESSAGE);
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
  const rows = text.split(/\r?\n/);
  const marked = rows[0] === PLAIN_HEADER;
  if (marked) rows.shift();
  for (const raw of rows) {
    let rest = raw;
    if (!marked) {
      for (let match = LRC_TIME_TAG.exec(rest); match; match = LRC_TIME_TAG.exec(rest)) rest = rest.slice(match[0].length);
    }
    rest = rest.trim();
    if (!rest) {
      gap = true;
    } else if (marked && rest.startsWith(TRANSLATION_PREFIX)) {
      const previous = lines.at(-1);
      if (!previous || gap || previous.translation) throw new Error("번역은 원문 바로 아래에 한 줄만 입력해 주세요.");
      previous.translation = rest.slice(TRANSLATION_PREFIX.length).trim();
    } else if (marked || !LRC_HEADER.test(rest)) {
      if (marked && rest.startsWith("\\")) rest = rest.slice(1);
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

type PlainLine = Pick<LyricLine, "text" | "translation" | "stanza">;

/** 가사의 글만 한 줄씩 적는다. 연 사이에는 빈 줄을 둔다(unsyncedLines가 같은 줄 목록으로 되읽는다. 번역은 적지 않는다). */
export function formatPlainLyrics(lines: readonly (LyricLine | SyncLine)[]): string {
  return lines.map((line, index) => (line.stanza && index > 0 ? `\n${line.text}` : line.text)).join("\n");
}

function escapePlainLine(text: string): string {
  return text.startsWith("\\") || text.startsWith(TRANSLATION_PREFIX) ? `\\${text}` : text;
}

/** TXT 파일의 시각·메타데이터처럼 보이는 줄은 직접 입력란에서도 원문으로 읽히게 한다. */
export function plainFileInput(text: string): string {
  const rows = text.split("\n");
  if (rows[0] === PLAIN_HEADER || !rows.some((row) => LRC_TIME_TAG.test(row) || LRC_HEADER.test(row.trim()))) {
    return text;
  }
  return [PLAIN_HEADER, ...rows.map((row) => escapePlainLine(row.trim()))].join("\n");
}

/** 외부 TXT의 평범한 줄을 번역으로 오인하지 않도록 표시가 필요한 파일만 버전을 붙인다. */
export function formatPlainFile(lines: readonly (LyricLine | SyncLine)[]): string {
  if (!lines.some(({ text, translation }) => translation || text === PLAIN_HEADER || LRC_TIME_TAG.test(text) || LRC_HEADER.test(text))) {
    return formatPlainLyrics(lines);
  }
  const rows = [PLAIN_HEADER];
  for (const line of lines) {
    if (line.stanza && rows.length > 1) rows.push("");
    const text = line.text.replace(/[\r\n]+/g, " ").trim();
    rows.push(escapePlainLine(text));
    if (line.translation) rows.push(TRANSLATION_PREFIX + line.translation.replace(/[\r\n]+/g, " ").trim());
  }
  return rows.join("\n");
}

export function parseManualLyrics(text: string): Lyrics {
  if (text.includes("\0")) throw new Error("올바른 가사 파일이 아닙니다.");
  if (text.length > MAX_MANUAL_CHARACTERS && characterCount(text) > MAX_MANUAL_CHARACTERS) {
    throw new Error("가사는 20만 자까지 입력할 수 있습니다.");
  }
  const timed = text.split(/\r?\n/, 1)[0] === PLAIN_HEADER ? [] : parseLrc(text, true);
  const lines = timed.length ? timed : unsyncedLines(text);
  if (!lines.length) throw new Error("가사를 찾을 수 없습니다.");
  if (lines.length > MAX_LYRIC_LINES) throw new Error(LIMIT_MESSAGE);
  return { synced: timed.length > 0, lines };
}

/**
 * 직접 넣은 글이나 LRCLIB 기록을 가사로 읽는다. 시간이 붙은 가사(`lrc`)에 [분:초.xx]가 붙은 줄이 있으면 그것을 쓰고,
 * 하나도 없으면 시각 없는 가사(`plain`)를 줄마다 나눠 쓴다. 직접 넣은 글은 둘에 같은 글을 넣는다. 가사가 없으면 줄이 비어 있다.
 */
export function readLyricsText(lrc: string, plain = lrc): Lyrics {
  try {
    const timed = lrc.split(/\r?\n/, 1)[0] === PLAIN_HEADER ? [] : parseLrc(lrc, false);
    if (timed.length > 0) return { synced: true, lines: timed };
    return { synced: false, lines: unsyncedLines(plain) };
  } catch {
    return { synced: false, lines: [] };
  }
}

function sanitizeLrcLine(text: string): string {
  const singleLine = text.replace(/[\r\n]+/g, " ").trim();
  return singleLine.startsWith("\u200B") || LRC_TIME_TAG.test(singleLine) ? `\u200B${singleLine}` : singleLine;
}

function lrcTag(ms: number): string {
  const minutes = String(Math.floor(ms / 60_000)).padStart(2, "0");
  const seconds = String(Math.floor(ms / 1000) % 60).padStart(2, "0");
  const fraction = String(ms % 1000).padStart(3, "0");
  return `[${minutes}:${seconds}.${ms % 10 === 0 ? fraction.slice(0, 2) : fraction}]`;
}

/** 10ms로 표현할 수 있으면 기존 두 자리, 아니면 세 자리로 적는다. 실제 중복만 1ms씩 분리한다. */
export function formatLrc(lines: readonly LyricLine[]): string {
  const out: string[] = [];
  let previousMs = -1;
  let pendingEnd: number | undefined;
  for (let i = 0; i < lines.length;) {
    const raw = Number.isFinite(lines[i].startMs) ? Math.round(lines[i].startMs) : 0;
    let next = i + 1;
    while (next < lines.length && Math.round(lines[next].startMs) === raw) next++;
    // 중복 묶음 뒤에 자리가 부족하면 앞쪽 여유를 써서 이후의 정상 시각을 밀지 않는다.
    let first = raw;
    if (next > i + 1 && raw <= MAX_LYRIC_MS) {
      const boundary = next < lines.length ? Math.round(lines[next].startMs) : MAX_LYRIC_MS + 1;
      if (boundary > raw) first = Math.min(raw, boundary - (next - i));
    }
    // 뒤의 묶음도 서로 겹칠 수 있다. 자정까지 남은 모든 줄에 최소 1ms씩 자리를 남긴다.
    // 이미 범위를 벗어난 원본은 잘라내지 않고 입력 검사에서 거절한다.
    if (raw <= MAX_LYRIC_MS) first = Math.min(first, MAX_LYRIC_MS - (lines.length - i - 1));
    let startMs = Math.max(previousMs + 1, first);
    for (; i < next; i++, startMs++) {
      // 다음 줄보다 늦은 빈 태그는 다시 읽을 때 그 줄의 간주로 잘못 붙는다.
      if (pendingEnd !== undefined && pendingEnd <= startMs) out.push(lrcTag(pendingEnd));
      const line = lines[i];
      const tag = lrcTag(startMs);
      if (line.stanza && i > 0) out.push("");
      out.push(`${tag} ${sanitizeLrcLine(line.text)}`);
      if (line.translation) out.push(`${tag} ${sanitizeLrcLine(line.translation)}`);
      const endMs = line.endMs === undefined ? NaN : Math.round(line.endMs);
      pendingEnd = Number.isFinite(endMs) && endMs > startMs && endMs > raw ? endMs : undefined;
      previousMs = startMs;
    }
  }
  if (pendingEnd !== undefined) out.push(lrcTag(pendingEnd));
  return out.join("\n");
}

/** 시각을 안 찍은 줄도 연 구분과 번역은 그대로 가진다. */
export type SyncLine = PlainLine & { startMs: number | null; endMs: number | null };
export type SyncDraft = {
  lines: SyncLine[];
  /** 다음에 시각을 찍을 줄. 끝까지 찍었으면 줄 수와 같다. */
  cursor: number;
};

export const EMPTY_SYNC_DRAFT: SyncDraft = { lines: [], cursor: 0 };

/**
 * LRC는 입력한 시각·간주를 우선한다. 일반 가사는 글자만 고치면 같은 위치의 시각을 유지하고,
 * 줄이 늘거나 줄면 바뀌지 않은 앞뒤 부분의 시각은 보존한다.
 */
export function buildSyncDraft(parsed: Lyrics, previous: SyncDraft = EMPTY_SYNC_DRAFT): SyncDraft {
  const { lines, synced } = parsed;
  if (!lines.length) return EMPTY_SYNC_DRAFT;
  const old = previous.lines;
  const removed = old.length - lines.length;
  let prefix = 0;
  let suffix = lines.length;
  if (removed !== 0 && old.length) {
    while (prefix < lines.length && lines[prefix].text === old[prefix]?.text) prefix++;
    while (suffix > prefix && suffix + removed > prefix && lines[suffix - 1].text === old[suffix + removed - 1].text) suffix--;
  }

  const draft = lines.map((line, i): SyncLine => {
    const prior = removed === 0 || i < prefix ? old[i] : i >= suffix ? old[i + removed] : undefined;
    const stanza = synced ? prior?.stanza : line.stanza;
    return {
      text: line.text,
      startMs: synced ? line.startMs : prior?.startMs ?? null,
      endMs: synced ? line.endMs ?? null : prior?.endMs ?? null,
      ...(line.translation ? { translation: line.translation } : null),
      ...(stanza ? { stanza } : null),
    };
  });
  const next = synced ? 0 : draft.findIndex((line) => line.startMs === null);
  return { lines: draft, cursor: next < 0 ? draft.length : next };
}

/** 모든 줄에 시각을 찍었으면 그 가사, 아니면 null */
export function syncedLines(draft: SyncDraft): LyricLine[] | null {
  if (!draft.lines.length || draft.lines.some((line) => line.startMs === null)) return null;
  return draft.lines.map(({ text, startMs, endMs, translation, stanza }) => ({
    text,
    startMs: startMs!,
    ...(endMs === null ? null : { endMs }),
    ...(translation ? { translation } : null),
    ...(stanza ? { stanza } : null),
  }));
}

/** 커서 이동·되돌리기만 했다면 공백, 머리말, 여러 시각이 붙은 줄까지 입력 그대로 둔다. */
export function syncEditText(text: string, entered: SyncDraft, draft: SyncDraft): string {
  if (entered.lines === draft.lines || draft.lines.every((line, i) =>
    line.startMs === entered.lines[i].startMs && line.endMs === entered.lines[i].endMs)) return text;
  const timed = syncedLines(draft);
  if (timed) return formatLrc(timed);
  // 일부만 찍은 시각은 초안에 둔다. 원래 LRC였거나 새로 옮겨 온 번역이 있으면 TXT로 풀어 적는다.
  if (entered.lines.some((line) => line.startMs === null) && !draft.lines.some((line) => line.translation)) return text;
  return formatPlainFile(draft.lines);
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
  let remaining = MAX_EXPANDED_LENGTH;
  const lines = to.map((line): LyricLine => {
    const key = matchKey(line.text);
    const found = known.get(key);
    if (!found) return line;
    const at = seen.get(key) ?? 0;
    seen.set(key, at + 1);
    const translation = at < found.length ? found[at] : found.findLast((text) => text);
    if (!translation) return line;
    // 한 줄을 여러 번 옮겨 붙일 때도 Rust 저장 경로와 같은 글자 수 제한을 적용한다.
    for (let i = 0; i < translation.length; i += translation.codePointAt(i)! > 0xffff ? 2 : 1) {
      if (--remaining < 0) throw new Error("기존 번역을 옮기면 번역이 100만 자를 넘습니다. 가사를 확인해 주세요.");
    }
    carried += 1;
    return { ...line, translation };
  });
  return { lines, carried };
}

/** 가사 전체의 시각을 한 번에 옮길 수 있는 한계(ms). 이보다 크게 어긋난 가사는 다른 곡의 것이다. */
export const MAX_SHIFT_MS = 600_000;
