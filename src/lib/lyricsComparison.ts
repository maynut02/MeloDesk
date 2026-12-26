import type { LyricLine, Lyrics } from "./song";

export type ComparisonRow = {
  current?: LyricLine;
  backup?: LyricLine;
  text: boolean;
  translation: boolean;
  timing: boolean;
  stanza: boolean;
};

export function isChanged(row: ComparisonRow) {
  return row.text || row.translation || row.timing || row.stanza;
}

function sameMetadata(a: LyricLine, b: LyricLine): boolean {
  return a.startMs === b.startMs && a.endMs === b.endMs && a.stanza === b.stanza && a.translation === b.translation;
}

function identical(a: LyricLine, b: LyricLine): boolean {
  return a.text === b.text && sameMetadata(a, b);
}

export type LyricsPair = { current: Lyrics; backup: Lyrics };

/** 대조표의 양쪽 줄 번호(-1은 빈칸)와 변경된 행 번호. 한 버퍼로 작업자에서 넘겨받는다. */
export type ComparisonIndex = {
  current: Int32Array<ArrayBuffer>;
  backup: Int32Array<ArrayBuffer>;
  changed: Int32Array<ArrayBuffer>;
};

const WINDOW = 1024;
// 메타데이터가 전부 일치해도 원문 한 줄을 더 대응하는 것보다 점수가 낮아야 한다.
const TEXT_SCORE = WINDOW + 1;

/** 같은 원문을 최대한 많이 대응하고, 동점이면 시각·번역까지 같은 줄을 우선한다. */
export function indexLyrics(current: Lyrics, backup: Lyrics, progress?: (percent: number) => void): ComparisonIndex {
  const a = current.lines;
  const b = backup.lines;
  const capacity = a.length + b.length;
  const buffer = new Int32Array(capacity * 3);
  const left = buffer.subarray(0, capacity);
  const right = buffer.subarray(capacity, capacity * 2);
  const changed = buffer.subarray(capacity * 2);
  let count = 0;
  let differences = 0;
  const pair = (x: number, y: number, same = x >= 0 && y >= 0 && identical(a[x], b[y])) => {
    left[count] = x;
    right[count] = y;
    if (!same || current.synced !== backup.synced) {
      changed[differences++] = count;
    }
    count++;
  };

  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length && identical(a[i], b[j])) pair(i++, j++, true);
  let endA = a.length;
  let endB = b.length;
  while (endA > i && endB > j && identical(a[endA - 1], b[endB - 1])) {
    endA--;
    endB--;
  }
  const gap = (toA: number, toB: number) => {
    while (i < toA || j < toB) pair(i < toA ? i++ : -1, j < toB ? j++ : -1);
  };

  // 뒤로 갈수록 창이 작아지므로 첫 표(최대 약 4 MiB)의 바깥 경계만 비우고 재사용한다.
  let lengths: Uint32Array | undefined;
  let texts: Map<string, number> | undefined;
  let ids: Uint16Array | undefined;
  let reported = 0;
  while (i < endA && j < endB) {
    if (identical(a[i], b[j])) {
      pair(i++, j++, true);
      continue;
    }
    const height = Math.min(endA - i, WINDOW);
    const width = Math.min(endB - j, WINDOW);
    // 원문이 같은 정사각 창은 대각선만이 모든 줄을 대응한다(시각만 일괄 변경한 경우 등).
    if (height === width) {
      let k = 0;
      while (k < width && a[i + k].text === b[j + k].text) k++;
      if (k === width) {
        gap(i + height, j + width);
        continue;
      }
    }

    // 겹치는 원문이 없으면 표를 만들지 않는다. 반 창만 소비해 다음 창의 정렬 후보를 남긴다.
    texts ??= new Map();
    texts.clear();
    for (let x = 0; x < height; x++) texts.set(a[i + x].text, x + 1);
    ids ??= new Uint16Array(width);
    let shared = false;
    for (let y = 0; y < width; y++) {
      ids[y] = texts.get(b[j + y].text) ?? 0;
      if (ids[y]) shared = true;
    }
    if (!shared) {
      const step = Math.min(height, width, WINDOW / 2);
      gap(i + step, j + step);
      continue;
    }

    const percent = Math.floor(100 * (i + j) / (endA + endB));
    if (progress && percent >= reported + 5) {
      progress(percent);
      reported = percent;
    }
    const stride = width + 1;
    if (!lengths) lengths = new Uint32Array((height + 1) * stride);
    else lengths.fill(0, height * stride, (height + 1) * stride);
    const startA = i;
    const startB = j;
    for (let x = height - 1; x >= 0; x--) {
      const line = a[startA + x];
      const id = texts.get(line.text);
      lengths[x * stride + width] = 0;
      for (let y = width - 1; y >= 0; y--) {
        const k = x * stride + y;
        const skip = Math.max(lengths[k + stride], lengths[k + 1]);
        lengths[k] = id === ids[y]
          ? Math.max(skip, TEXT_SCORE + Number(sameMetadata(line, b[startB + y])) + lengths[k + stride + 1])
          : skip;
      }
    }
    let x = 0;
    let y = 0;
    while (x < height && y < width) {
      const k = x * stride + y;
      const line = a[startA + x];
      const candidate = b[startB + y];
      const matched = line.text === candidate.text;
      const same = matched && sameMetadata(line, candidate);
      if (matched && lengths[k] === TEXT_SCORE + Number(same) + lengths[k + stride + 1]) {
        gap(startA + x, startB + y);
        pair(i++, j++, same);
        x++;
        y++;
      } else if (lengths[k + stride] >= lengths[k + 1]) x++;
      else y++;
    }
  }
  gap(endA, endB);
  while (i < a.length) pair(i++, j++, true);
  return {
    current: left.subarray(0, count),
    backup: right.subarray(0, count),
    changed: changed.subarray(0, differences),
  };
}

/** 긴 가사도 화면에 보일 행만 원문과 연결한다. */
export function compareLyrics(current: Lyrics, backup: Lyrics, page?: {
  index: ComparisonIndex;
  onlyChanges: boolean;
  offset: number;
  limit: number;
}): ComparisonRow[] {
  const index = page?.index ?? indexLyrics(current, backup);
  const count = page?.onlyChanges ? index.changed.length : index.current.length;
  const end = page ? Math.min(count, page.offset + page.limit) : count;
  const rows: ComparisonRow[] = [];
  for (let i = page?.offset ?? 0; i < end; i++) {
    const at = page?.onlyChanges ? index.changed[i] : i;
    const left = current.lines[index.current[at]];
    const right = backup.lines[index.backup[at]];
    rows.push({
      current: left,
      backup: right,
      text: left?.text !== right?.text,
      translation: left?.translation !== right?.translation,
      timing: current.synced !== backup.synced || left?.startMs !== right?.startMs || left?.endMs !== right?.endMs,
      stanza: left?.stanza !== right?.stanza,
    });
  }
  return rows;
}
