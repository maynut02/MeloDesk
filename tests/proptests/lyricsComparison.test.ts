import assert from "node:assert/strict";
import { test } from "node:test";
import { compareLyrics, indexLyrics, isChanged } from "@/lib/lyricsComparison";

const plain = (...text: string[]) => ({ synced: false, lines: text.map((text) => ({ text, startMs: 0 })) });

test("같은 후렴이 반복되면 시각과 번역이 일치하는 줄을 먼저 대응한다", () => {
  const lines = [{ text: "A", startMs: 1000 }, { text: "A", startMs: 2000, translation: "둘" }];
  const rows = compareLyrics({ synced: true, lines }, { synced: true, lines: [lines[1]] });
  assert.deepEqual(rows.filter(isChanged).map((r) => [r.current, r.backup]), [[lines[0], undefined]]);
  const repeated = [{ text: "A", startMs: 0, translation: "첫" }, { text: "A", startMs: 0, translation: "둘" }];
  const added = compareLyrics({ synced: false, lines: [repeated[1]] }, { synced: false, lines: repeated });
  assert.deepEqual(added.filter(isChanged).map((r) => [r.current, r.backup]), [[undefined, repeated[0]]]);
});

test("바깥쪽 원문도 바뀐 경우 반복 후렴에서 번역과 시각이 같은 쪽을 남긴다", () => {
  const chorus = { text: "후렴", startMs: 2000, translation: "Chorus" };
  const earlier = { ...chorus, startMs: 1000 };
  const current = { synced: true, lines: [earlier, chorus, { text: "전", startMs: 3000 }] };
  const backup = { synced: true, lines: [{ ...chorus }, { text: "후", startMs: 3000 }] };
  const rows = compareLyrics(current, backup);
  assert.deepEqual(rows.filter(isChanged).map((r) => [r.current, r.backup]), [
    [earlier, undefined], [current.lines[2], backup.lines[1]],
  ]);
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

test("빈 가사와 간주도 양쪽의 빠진 줄을 구분한다", () => {
  const interlude = { synced: true, lines: [{ text: "", startMs: 0, endMs: 700 }] };
  assert.deepEqual(compareLyrics(plain(), plain()), []);
  for (const [left, right] of [[plain(), interlude], [interlude, plain()]]) {
    const index = indexLyrics(left, right);
    const rows = compareLyrics(left, right, { index, onlyChanges: true, offset: 0, limit: 100 });
    assert.deepEqual(rows, [{
      current: left.lines[0], backup: right.lines[0],
      text: true, timing: true, translation: false, stanza: false,
    }]);
  }
});

test("같은 원문 전체를 보존하는 대응이 일부 시각만 일치하는 대응보다 우선한다", () => {
  const current = { synced: true, lines: Array.from({ length: 2100 }, (_, i) => ({ text: "반복", startMs: i })) };
  const backup = { synced: true, lines: current.lines.map((line) => ({ ...line, startMs: line.startMs + 1 })) };
  const index = indexLyrics(current, backup);
  const page = compareLyrics(current, backup, { index, onlyChanges: true, offset: 2098, limit: 100 });
  assert.deepEqual(page.map((r) => [r.current?.startMs, r.backup?.startMs, r.text, r.timing]), [
    [2098, 2099, false, true], [2099, 2100, false, true],
  ]);
});

test("공통 원문이 없는 창 다음에 경계를 넘어 나타나는 원문을 놓치지 않는다", () => {
  const current = plain(...Array.from({ length: 1400 }, (_, i) => `앞 ${i}`));
  const backup = plain(...Array.from({ length: 1470 }, (_, i) => `뒤 ${i}`));
  current.lines[900].text = backup.lines[1100].text = "넘어온 줄";
  current.lines[1190].text = backup.lines[1250].text = "이어지는 줄";
  const rows = compareLyrics(current, backup);
  assert.deepEqual(rows.filter((r) => !isChanged(r)).map((r) => r.current?.text), ["넘어온 줄", "이어지는 줄"]);
  assert.deepEqual(rows.map((r) => r.current).filter(Boolean), current.lines);
  assert.deepEqual(rows.map((r) => r.backup).filter(Boolean), backup.lines);
});

test("작아진 마지막 창도 앞선 창의 값이 섞이지 않고 전송 후 전체·변경 행을 각각 페이지로 읽는다", () => {
  const words = Array.from({ length: 1700 }, (_, i) => `줄 ${i}`);
  const current = plain("기존", ...words, "기존 끝");
  const backup = plain("변경", ...words.slice(0, 80), "추가", ...words.slice(80, 1240), ...words.slice(1241), "변경 끝");
  const result = indexLyrics(current, backup);
  const index = structuredClone(result, { transfer: [result.current.buffer] });
  const view = (onlyChanges: boolean, offset: number, limit: number) =>
    compareLyrics(current, backup, { index, onlyChanges, offset, limit }).map((r) => [r.current?.text, r.backup?.text]);
  assert.deepEqual(view(false, 80, 3), [["줄 79", "줄 79"], [undefined, "추가"], ["줄 80", "줄 80"]]);
  assert.deepEqual(view(true, 0, 2), [["기존", "변경"], [undefined, "추가"]]);
  assert.deepEqual(view(true, 2, 100), [["줄 1240", undefined], ["기존 끝", "변경 끝"]]);
});
