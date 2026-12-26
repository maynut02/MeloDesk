import assert from "node:assert/strict";
import { test } from "node:test";
import { compareLyrics, isChanged } from "@/lib/lyricsComparison";

const plain = (...text: string[]) => ({ synced: false, lines: text.map((text) => ({ text, startMs: 0 })) });

test("같은 후렴이 반복되면 시각과 번역이 일치하는 줄을 먼저 대응한다", () => {
  const lines = [{ text: "A", startMs: 1000 }, { text: "A", startMs: 2000, translation: "둘" }];
  const rows = compareLyrics({ synced: true, lines }, { synced: true, lines: [lines[1]] });
  assert.deepEqual(rows.filter(isChanged).map((r) => [r.current, r.backup]), [[lines[0], undefined]]);
  const repeated = [{ text: "A", startMs: 0, translation: "첫" }, { text: "A", startMs: 0, translation: "둘" }];
  const added = compareLyrics({ synced: false, lines: [repeated[1]] }, { synced: false, lines: repeated });
  assert.deepEqual(added.filter(isChanged).map((r) => [r.current, r.backup]), [[undefined, repeated[0]]]);
});

test("가사 추가, 삭제, 교체 뒤에도 같은 줄끼리 대응한다", () => {
  const left = plain("첫", "삭제", "둘", "전", "셋", "끝");
  const right = plain("첫", "둘", "후", "셋", "추가", "끝");
  const rows = compareLyrics(left, right);
  assert.deepEqual(rows.filter(isChanged).map((r) => [r.current?.text, r.backup?.text]), [
    ["삭제", undefined], ["전", "후"], [undefined, "추가"],
  ]);
  assert.deepEqual(rows.map((r) => r.current).filter(Boolean), left.lines);
  assert.deepEqual(rows.map((r) => r.backup).filter(Boolean), right.lines);
});

test("가사 원문이 같아도 번역, 연 구분, 싱크 유무와 끝 시각을 구분한다", () => {
  const base = plain("첫 줄");
  const line = base.lines[0];
  assert.equal(compareLyrics(base, base).some(isChanged), false);
  assert.equal(compareLyrics(base, { ...base, synced: true })[0].timing, true);
  assert.equal(compareLyrics(base, { ...base, lines: [{ ...line, stanza: true }] })[0].stanza, true);
  const [diff] = compareLyrics({ ...base, synced: true }, {
    synced: true, lines: [{ ...line, translation: "First line", endMs: 1201 }],
  });
  assert.equal(diff.text, false);
  assert.equal(diff.translation, true);
  assert.equal(diff.timing, true);
});

test("반복되는 후렴과 긴 가사에서도 양쪽 줄을 빠짐없이 유지한다", () => {
  for (const n of [3, 5000]) {
    const a = plain(...Array.from({ length: n }, (_, i) => String(i % 3)));
    const b = plain("새 줄", ...a.lines.map((l) => l.text), "마지막");
    const rows = compareLyrics(a, b);
    assert.equal(rows.filter(isChanged).length, 2);
    assert.deepEqual(rows.map((r) => r.current).filter(Boolean), a.lines);
    assert.deepEqual(rows.map((r) => r.backup).filter(Boolean), b.lines);
  }
});
