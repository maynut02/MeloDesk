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

function identical(a: LyricLine, b: LyricLine): boolean {
  return a.text === b.text && a.translation === b.translation && a.startMs === b.startMs
    && a.endMs === b.endMs && a.stanza === b.stanza;
}

/** Maximize text matches, breaking ties in favor of identical lines (repeated choruses). */
export function compareLyrics(current: Lyrics, backup: Lyrics): ComparisonRow[] {
  const a = current.lines;
  const b = backup.lines;
  const rows: ComparisonRow[] = [];
  const pair = (left?: LyricLine, right?: LyricLine) => {
    rows.push({
      current: left,
      backup: right,
      text: left?.text !== right?.text,
      translation: left?.translation !== right?.translation,
      timing: current.synced !== backup.synced || left?.startMs !== right?.startMs || left?.endMs !== right?.endMs,
      stanza: left?.stanza !== right?.stanza,
    });
  };

  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length && identical(a[i], b[j])) pair(a[i++], b[j++]);
  let endA = a.length;
  let endB = b.length;
  while (endA > i && endB > j && identical(a[endA - 1], b[endB - 1])) {
    endA--;
    endB--;
  }
  const gap = (toA: number, toB: number) => {
    while (i < toA || j < toB) pair(i < toA ? a[i++] : undefined, j < toB ? b[j++] : undefined);
  };

  // Bound the alignment table to about 4 MiB, even for long songs.
  const windowSize = 1024;
  const score = (left: LyricLine, right: LyricLine) =>
    left.text === right.text ? windowSize + 1 + Number(identical(left, right)) : 0;
  while (i < endA && j < endB) {
    if (identical(a[i], b[j])) {
      pair(a[i++], b[j++]);
      continue;
    }
    const height = Math.min(endA - i, windowSize);
    const width = Math.min(endB - j, windowSize);
    const stride = width + 1;
    const lengths = new Uint32Array((height + 1) * stride);
    const startA = i;
    const startB = j;
    for (let x = height - 1; x >= 0; x--) {
      for (let y = width - 1; y >= 0; y--) {
        const k = x * stride + y;
        lengths[k] = Math.max(
          score(a[startA + x], b[startB + y]) + lengths[k + stride + 1],
          lengths[k + stride], lengths[k + 1],
        );
      }
    }
    let x = 0;
    let y = 0;
    while (x < height && y < width) {
      const k = x * stride + y;
      const match = score(a[startA + x], b[startB + y]);
      if (match && lengths[k] === match + lengths[k + stride + 1]) {
        gap(startA + x, startB + y);
        pair(a[i++], b[j++]);
        x++;
        y++;
      } else if (lengths[k + stride] >= lengths[k + 1]) x++;
      else y++;
    }
    // No shared text in this window. Pair replacements and retain lookahead.
    if (i === startA && j === startB) {
      const step = Math.min(height, width, windowSize / 2);
      gap(i + step, j + step);
    }
  }
  gap(endA, endB);
  while (i < a.length) pair(a[i++], b[j++]);
  return rows;
}
