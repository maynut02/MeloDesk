import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  buildSyncDraft,
  carryTranslations,
  ensureSortedLines,
  findLineIndex,
  formatLrc,
  formatPlainLyrics,
  formatStamp,
  formatTime,
  interludeGap,
  locate,
  nextLyricCueMs,
  parseManualLyrics,
  plainLyricLines,
  readLyricsText,
  syncedLines,
  syncEditText,
} from "@/lib/lyrics";
import type { LyricLine } from "@/lib/song";
import { lyricsFileText } from "@/lib/lyricsExport";
import { manualLyricsMode, readLyricsFile } from "@/lib/lyricsFile";
import { forall, gens, noShrink, shrinkArray, shrinkFloat, shrinkString } from "./harness";

const ORACLE_STRIP = /[\s\p{P}\p{S}]+/gu;

test("일반 가사 파일에 섞인 번역과 연 구분은 원문과 구별된다", () => {
  const original = { synced: false, lines: [
    { startMs: 0, text: "First", translation: "첫 줄" },
    { startMs: 0, text: "↳ Second", stanza: true as const },
    { startMs: 0, text: "[00:01]Literal", translation: "셋째" },
  ] };
  assert.deepEqual(readLyricsText(lyricsFileText(original)), original);
  assert.deepEqual(parseManualLyrics(lyricsFileText(original)), original);
});

test("번역을 합치기 전 시각 태그가 5,000개를 넘는 LRC는 거절한다", async () => {
  const file = new File([Array.from({ length: 2501 }, (_, i) => `[00:${i}]A\n[00:${i}]가`).join("\n")], "long.lrc");
  await assert.rejects(readLyricsFile(file), /5,000/);
});

test("LRC 5,000개는 재입력되고 번역 2,501쌍이나 간주로 초과하면 내보내기 전에 JSON을 안내한다", async () => {
  const lines = Array.from({ length: 2500 }, (_, i) => ({ startMs: i * 11, text: `Line ${i}`, translation: `번역 ${i}` }));
  const lyrics = { synced: true, lines };
  const opened = await readLyricsFile(new File([lyricsFileText(lyrics)], "limit.lrc"));
  assert.deepEqual(parseManualLyrics(opened), lyrics);
  assert.throws(() => lyricsFileText({ synced: true, lines: [{ ...lines[0], endMs: 7 }, ...lines.slice(1)] }), /5,000.*JSON/);
  lines.push({ startMs: 30_000, text: "마지막", translation: "Last" });
  assert.throws(() => lyricsFileText(lyrics), /5,000.*JSON/);
  const plain = { synced: false, lines: lines.map((line) => ({ ...line, startMs: 0 })) };
  assert.deepEqual(parseManualLyrics(await readLyricsFile(new File([lyricsFileText(plain)], "plain.txt"))), plain);
});

test("내보내기 검사는 문자 수와 마지막 줄바꿈, 24시간 한계를 실제 파일 열기와 동일하게 적용한다", async () => {
  const text = "𐐀".repeat(199_999);
  const plain = { synced: false, lines: [{ startMs: 0, text }] };
  assert.deepEqual(parseManualLyrics(await readLyricsFile(new File([lyricsFileText(plain)], "edge.txt"))), plain);
  assert.throws(() => lyricsFileText({ synced: false, lines: [{ startMs: 0, text: text + "A" }] }), /20만.*JSON/);
  assert.throws(() => lyricsFileText({ synced: true, lines: [{ startMs: 86_400_001, text: "A" }] }), /24시간.*JSON/);
  assert.throws(() => lyricsFileText({ synced: true, lines: [{ startMs: 0, text: " ", translation: "A" }] }), /JSON/);
  assert.throws(() => lyricsFileText({ synced: true, lines: [{ startMs: 0, text: "A\0B" }] }), /JSON/);
});

test("밀리초 LRC는 10ms로 표현할 수 있는 태그만 두 자리로 적고, 표시용 시각은 그대로 둔다", async () => {
  const lyrics = { synced: true, lines: [
    { startMs: 0, endMs: 1, text: "처음" },
    { startMs: 1, endMs: 2, text: "둘째", translation: "Second" },
    { startMs: 3, text: "[00:12] 가사", translation: "\u200B[00:13] literal" },
    { startMs: 59_999, endMs: 60_000, text: "마지막" },
    { startMs: 60_000, endMs: 60_009, text: "분 경계" },
    { startMs: 86_399_999, endMs: 86_400_000, text: "하루 경계" },
  ] };
  const text = lyricsFileText(lyrics);
  assert.match(text, /^\[00:00\.00\] 처음\r\n\[00:00\.001\]\r\n\[00:00\.001\] 둘째\r\n\[00:00\.001\] Second/);
  assert.match(text, /\[00:59\.999\] 마지막\r\n\[01:00\.00\]/);
  assert.match(text, /\[1439:59\.999\] 하루 경계\r\n\[1440:00\.00\]/);
  assert.equal(formatStamp(59_999), "1:00.00");
  assert.deepEqual(parseManualLyrics(await readLyricsFile(new File([text], "high.lrc"))), lyrics);
  assert.equal(parseManualLyrics("[00:59.9995]round").lines[0].startMs, 60_000);
  assert.throws(() => parseManualLyrics("[1439:59.9995]ok\n[1440:00.0005]bad"), /24시간/);
});

test("동일한 시작을 분리해도 이후 시각이 누적 이동하지 않고, 잘못된 간주는 다음 줄에 붙지 않는다", () => {
  const lines = [
    { startMs: 1000, endMs: 1040, text: "A" },
    { startMs: 1000, endMs: 1001, text: "B", translation: "비" },
    { startMs: 1002, endMs: 999, text: "C" },
    { startMs: 1003, endMs: NaN, text: "D" },
    { startMs: 1004, endMs: 1005, text: "E" },
    { startMs: 1005, text: "F" },
  ];
  assert.deepEqual(parseManualLyrics(formatLrc(lines)).lines, [
    { startMs: 1000, text: "A" },
    { startMs: 1001, text: "B", translation: "비" },
    { startMs: 1002, text: "C" },
    { startMs: 1003, text: "D" },
    { startMs: 1004, endMs: 1005, text: "E" },
    { startMs: 1005, text: "F" },
  ]);
});

test("중복된 시각 직후에 1ms 간격의 가사가 이어지면 앞 여유를 쓰고 24시간 경계도 넘지 않는다", () => {
  const lines = [
    { startMs: 0, endMs: 1000, text: "first" },
    { startMs: 1000, text: "A" },
    { startMs: 1000, text: "B" },
    { startMs: 1001, text: "C" },
    { startMs: 1002, text: "D" },
    { startMs: 86_400_000, text: "E" },
    { startMs: 86_400_000, text: "F" },
  ];
  const restored = parseManualLyrics(lyricsFileText({ synced: true, lines }));
  assert.deepEqual(restored.lines.map((line) => line.startMs), [0, 999, 1000, 1001, 1002, 86_399_999, 86_400_000]);
  assert.ok(restored.lines.every((line) => line.endMs === undefined));
});

test("24시간 끝에 연속된 중복 묶음 모두의 자리를 먼저 확보한다", () => {
  const lines = [86_399_999, 86_399_999, 86_400_000, 86_400_000].map((startMs, i) => ({ startMs, text: `가사 ${i}` }));
  const restored = parseManualLyrics(lyricsFileText({ synced: true, lines }));
  assert.deepEqual(restored.lines.map((line) => line.startMs), [86_399_997, 86_399_998, 86_399_999, 86_400_000]);
  assert.deepEqual(restored.lines.map((line) => line.text), lines.map((line) => line.text));
});

test("파일을 읽는 동안 현재 가사로 바꾸기와 싱크 시작·재개를 모두 막는다", () => {
  assert.equal(manualLyricsMode(true, "", null, false), "busy");
  assert.equal(manualLyricsMode(true, "기존 가사", null, true), "busy");
  assert.equal(manualLyricsMode(true, "초안", "초안", false), "busy");
  assert.equal(manualLyricsMode(false, "기존 가사", null, true), "sync");
});

test("여러 시각이 공유하던 원문을 풀어 쓴 뒤 20만 자를 넘어도 편집 전까지 부분 싱크를 재개한다", () => {
  const text = `[00:01.001][00:02.003]${"가".repeat(105_000)}`;
  const entered = buildSyncDraft(parseManualLyrics(text));
  const partial = { cursor: 1, lines: [entered.lines[0], { ...entered.lines[1], startMs: null }] };
  const edited = syncEditText(text, entered, partial);
  assert.throws(() => parseManualLyrics(edited), /20만/);
  assert.equal(manualLyricsMode(false, edited, edited, false), "resume");
  assert.equal(manualLyricsMode(false, edited + "수정", edited, false), "replace");
  assert.equal(manualLyricsMode(false, edited, null, false), "replace");
});

test("싱크에서 커서만 이동하거나 시간을 되돌리면 원문과 빈 줄을 그대로 돌려준다", () => {
  for (const text of [
    "  첫째  \n둘째\n\n\n  셋째 \n",
    "[MeloDesk TXT v1]\n첫째\n↳ First\n\n둘째\n",
    "[ar:Artist]\n[00:00.001][00:00.003]  A  \n[00:00.005]\n",
  ]) {
    const entered = buildSyncDraft(parseManualLyrics(text));
    assert.equal(syncEditText(text, entered, { ...entered, cursor: 1 }), text);
    assert.equal(syncEditText(text, entered, { lines: entered.lines.map((line) => ({ ...line })), cursor: 0 }), text);
  }
});

test("부분 싱크에서 연과 번역을 유지하고, 오타 수정·줄 삽입 뒤에도 기존 시각과 간주를 이어 쓴다", () => {
  const text = "[MeloDesk TXT v1]\n첫째\n↳ First\n\n둘째\n셋째";
  const entered = buildSyncDraft(parseManualLyrics(text));
  const partial = { cursor: 1, lines: [
    { ...entered.lines[0], startMs: 1001, endMs: 1003 },
    entered.lines[1],
    { ...entered.lines[2], startMs: 1007 },
  ] };
  const edited = syncEditText(text, entered, partial);
  assert.deepEqual(parseManualLyrics(edited), parseManualLyrics(text));
  const resumed = buildSyncDraft(parseManualLyrics(edited.replace("둘째", "두 번째")), partial);
  assert.equal(resumed.cursor, 1);
  assert.equal(resumed.lines[1].stanza, true);
  assert.equal(resumed.lines[0].translation, "First");
  assert.equal(resumed.lines[0].endMs, 1003);
  assert.equal(syncedLines(resumed), null);
  const inserted = buildSyncDraft(parseManualLyrics(edited.replace("셋째", "추가\n셋째")), partial);
  assert.deepEqual(inserted.lines.map((line) => line.startMs), [1001, null, null, 1007]);
  const full = { cursor: 2, lines: resumed.lines.map((line) => ({ ...line, startMs: line.startMs ?? 1004 })) };
  const lrc = syncEditText(edited, resumed, full);
  assert.match(lrc, /\[00:01\.003\]\n\n\[00:01\.004\] 두 번째/);
  const timed = buildSyncDraft(parseManualLyrics(lrc), full);
  assert.deepEqual(timed.lines, full.lines);
  const undone = { ...timed, lines: timed.lines.map((line, i) => (i === 1 ? { ...line, startMs: null } : line)) };
  assert.deepEqual(parseManualLyrics(syncEditText(lrc, timed, undone)), parseManualLyrics(edited.replace("둘째", "두 번째")));
});

test("TXT 속 시각·머리말·번역처럼 보이는 글도 원문으로 남긴다", async () => {
  const text = "First\n[00:10]Literal\n[ar:Words]\n\n↳ 원문\n\\끝";
  const opened = await readLyricsFile(new File([text], "plain.TXT"));
  const lyrics = parseManualLyrics(opened);
  assert.equal(lyrics.synced, false);
  assert.deepEqual(lyrics.lines.map((l) => l.text), text.split("\n").filter(Boolean));
  assert.equal(lyrics.lines[3].stanza, true);
  assert.equal(lyrics.lines.some((l) => l.translation), false);
  const marked = lyricsFileText({ synced: false, lines: [{ startMs: 0, text: "A", translation: "가" }] });
  assert.equal(parseManualLyrics(await readLyricsFile(new File([marked], "one.txt"))).lines[0].translation, "가");
});

test("기존 번역을 반복되는 가사에 옮길 때도 확장 한도를 지킨다", () => {
  const from = [{ startMs: 0, text: "A", translation: "가".repeat(100_000) }];
  const to = parseManualLyrics("A\n".repeat(11)).lines;
  assert.throws(() => carryTranslations(from, to), /번역/);
  assert.equal(to.some((l) => l.translation), false);
});

function oracleMatchKey(text: string): string {
  return text.normalize("NFKC").toLowerCase().replace(ORACLE_STRIP, "") || text.trim();
}

function linearFindLineIndex(lines: readonly LyricLine[], ms: number): number {
  if (!Number.isFinite(ms) || lines.length === 0) return -1;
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

function parseStampCs(stamp: string): number {
  const m = /^(\d+):([0-5]\d)\.(\d{2})$/.exec(stamp);
  assert.ok(m, `formatStamp produced invalid stamp "${stamp}"`);
  return Number(m[1]) * 6000 + Number(m[2]) * 100 + Number(m[3]);
}

describe("lyrics.ts property suite (FE-17, FE-18, B1, B52, B53)", () => {
  test("[B1] matchKey fast-path matches NFKC regex oracle across all 63,488 BMP codepoints & random strings", () => {
    // Exhaustive BMP verification (excluding UTF-16 surrogates 0xD800..0xDFFF) via carryTranslations:
    // Appending U+00A0 (NO-BREAK SPACE) forces matchKey() onto its exact NFKC+regex slow path without
    // changing the normalized key of `"a" + ch + "b"`, avoiding any false failure on non-idempotent NFKC
    // codepoints like U+00A8 (where NFKC(s) -> "a \u0308b" -> strip -> "a\u0308b" -> NFKC -> "äb").
    let checked = 0;
    for (let cp = 0; cp <= 0xffff; cp += 1) {
      if (cp >= 0xd800 && cp <= 0xdfff) continue;
      checked += 1;
      const ch = String.fromCharCode(cp);
      const s = `a${ch}b`;
      const slowForced = `${s}\u00A0`;
      const o = oracleMatchKey(s);

      // 1) Fast-path vs slow-path exact equivalence
      const fastVsSlow = carryTranslations(
        [{ startMs: 0, text: s, translation: "T" }],
        [{ startMs: 0, text: slowForced }],
      );
      assert.equal(
        fastVsSlow.carried,
        1,
        `BMP U+${cp.toString(16).toUpperCase().padStart(4, "0")}: fast-path diverged from slow-path (oracle="${o}")`,
      );

      // 2) Strip oracle verification against "ab"
      const vsAb = carryTranslations(
        [{ startMs: 0, text: s, translation: "T" }],
        [{ startMs: 0, text: "ab" }],
      );
      assert.equal(
        vsAb.carried,
        o === "ab" ? 1 : 0,
        `BMP U+${cp.toString(16).toUpperCase().padStart(4, "0")}: strip mismatch (oracle="${o}")`,
      );
    }
    assert.equal(checked, 63_488);

    // Randomized multi-script + punctuation + long (>256) strings
    const alphabet =
      "ABCabc123 \t\n.,!?-_·—–‘’“”…()[]{}가나다라마바사아이유あいうえおアイウエオ漢字ＡＢＣ１２３　、。「」";
    forall(
      "matchKey multi-script & long string parity vs NFKC regex oracle",
      500,
      (rng) => {
        const len = rng.bool(0.15) ? rng.int(257, 320) : rng.int(0, 64);
        let s = rng.string(alphabet, len, len);
        if (rng.bool(0.15)) s += "🎵🔥";
        return s;
      },
      shrinkString,
      (s) => {
        const o = oracleMatchKey(s);
        // Compare against slow-path forced via U+00A0 (when stripped output is non-empty) or oracle fixed point
        const target = oracleMatchKey(o) === o ? o : `${s}\u00A0`;
        const eq = carryTranslations(
          [{ startMs: 0, text: s, translation: "T" }],
          [{ startMs: 0, text: target }],
        );
        assert.equal(eq.carried, 1, `matchKey(${JSON.stringify(s)}) must match oracle ${JSON.stringify(o)}`);

        // Verify distinct non-equivalent sentinel never falsely collides
        const sentinel = "zzzzdistinct9999";
        if (o !== sentinel) {
          const neq = carryTranslations(
            [{ startMs: 0, text: s, translation: "T" }],
            [{ startMs: 0, text: sentinel }],
          );
          assert.equal(neq.carried, 0);
        }
      },
    );
  });

  test("[B52] formatTime & formatStamp totality, >=1h formatting, and monotonicity", () => {
    forall(
      "formatTime and formatStamp on adversarial & bounded timestamps",
      600,
      (rng) =>
        rng.weighted<number>([
          [2, () => gens.adversarialNumber(rng)],
          [3, () => rng.float(0, 3_600_000)],
          [3, () => rng.float(3_600_000, 1e11)],
          [2, () => rng.int(-10_000, 0)],
        ]),
      shrinkFloat,
      (ms) => {
        const t = formatTime(ms);
        const st = formatStamp(ms);
        assert.ok(!t.includes("NaN") && !t.includes("Infinity"), `formatTime(${ms}) => "${t}"`);
        assert.ok(!st.includes("NaN") && !st.includes("Infinity"), `formatStamp(${ms}) => "${st}"`);
        if (!Number.isFinite(ms) || ms <= 0) {
          assert.equal(t, "0:00");
          assert.equal(st, "0:00.00");
        } else {
          const totalSec = Math.floor(ms / 1000);
          if (totalSec >= 3600) {
            assert.match(t, /^\d+:[0-5]\d:[0-5]\d$/, `>=1h formatTime(${ms}) => "${t}"`);
          } else {
            assert.match(t, /^\d+:[0-5]\d$/, `<1h formatTime(${ms}) => "${t}"`);
          }
          assert.match(st, /^\d+:[0-5]\d\.\d{2}$/, `formatStamp(${ms}) => "${st}"`);
        }
      },
    );

    forall(
      "formatStamp is monotonically non-decreasing for finite non-negative ms",
      400,
      (rng) => {
        const a = rng.float(0, 1e9);
        const b = a + rng.float(0, 1e7);
        return { a, b };
      },
      noShrink,
      ({ a, b }) => {
        assert.ok(parseStampCs(formatStamp(a)) <= parseStampCs(formatStamp(b)));
      },
    );
  });

  test("[FE-18][B53] formatLrc/readLyricsText lossless round-trip, ms slot separation, tag escaping & overflow/bomb rejection", () => {
    forall(
      "formatLrc -> readLyricsText lossless round-trip for 10ms-aligned strictly increasing lines",
      400,
      (rng) => gens.sortedLyricLines(rng, 1, 18),
      (lines) => shrinkArray(lines),
      (lines) => {
        // Ensure strictly increasing 10ms slots with non-empty trimmed text/translations
        const canonical: LyricLine[] = [];
        let lastCs = -1;
        for (const l of lines) {
          const cs = Math.max(lastCs + 1, Math.round(l.startMs / 10));
          lastCs = cs;
          const nextLine: LyricLine = { startMs: cs * 10, text: l.text.trim() };
          if (l.translation?.trim()) nextLine.translation = l.translation.trim();
          canonical.push(nextLine);
        }
        // Attach valid non-overlapping endMs aligned to 10ms strictly between startMs and next.startMs
        for (let i = 0; i < canonical.length; i += 1) {
          const origEnd = lines[i].endMs;
          if (origEnd !== undefined) {
            const endCs = Math.round(origEnd / 10);
            const curCs = canonical[i].startMs / 10;
            const nextCs = i + 1 < canonical.length ? canonical[i + 1].startMs / 10 : curCs + 500;
            if (endCs > curCs && endCs <= nextCs) {
              canonical[i].endMs = endCs * 10;
            }
          }
        }

        const lrc = formatLrc(canonical);
        const parsed = readLyricsText(lrc);
        assert.equal(parsed.synced, true);
        assert.equal(parsed.lines.length, canonical.length, "line count must survive round-trip");
        for (let i = 0; i < canonical.length; i += 1) {
          assert.equal(parsed.lines[i].startMs, canonical[i].startMs, `line ${i} startMs`);
          assert.equal(parsed.lines[i].endMs, canonical[i].endMs, `line ${i} endMs`);
          assert.equal(parsed.lines[i].text, canonical[i].text, `line ${i} text`);
          assert.equal(parsed.lines[i].translation, canonical[i].translation, `line ${i} translation`);
        }
      },
    );

    // FE-18: Centisecond collision (e.g. 1000ms and 1004ms) must NEVER collapse into translation
    forall(
      "formatLrc separates collisions while preserving distinct millisecond positions",
      300,
      (rng) => {
        const base = rng.int(0, 60_000);
        const count = rng.int(2, 8);
        return Array.from({ length: count }, (_, i) => ({
          startMs: base + rng.int(0, 4),
          text: `Line ${i} ${rng.bool(0.3) ? "[00:05.00] tag" : "text"}`,
        })) satisfies LyricLine[];
      },
      noShrink,
      (lines) => {
        const parsed = readLyricsText(formatLrc(lines));
        assert.equal(parsed.synced, true);
        assert.equal(parsed.lines.length, lines.length, "colliding lines must not collapse into translations");
        for (let i = 0; i < lines.length; i += 1) {
          assert.equal(parsed.lines[i].text, lines[i].text);
          assert.equal(parsed.lines[i].translation, undefined);
          if (i > 0) assert.ok(parsed.lines[i].startMs > parsed.lines[i - 1].startMs);
          assert.ok(Math.abs(parsed.lines[i].startMs - lines[i].startMs) <= lines.length + 4);
        }
      },
    );

    // FE-18: Overflowing / huge timestamps & plain header preservation vs standard LRC header stripping
    forall(
      "readLyricsText skips non-finite/overflow timestamps and preserves non-header bracket lines",
      250,
      (rng) => {
        const digits = rng.int(16, 320);
        const hugeMinutes = "9".repeat(digits);
        const validMs = rng.int(1, 300) * 1000;
        const sectionTag = rng.pick(["[Chorus: All]", "[Verse 1: Solo]", "[Bridge: Acoustic]", "[Outro: Fade]"]);
        const stdHeader = rng.pick([
          "[ti:Song Title]",
          "[ar:Artist Name]",
          "[al:Album Name]",
          "[au:Author]",
          "[by:Creator]",
          "[offset:100]",
          "[re:MeloDesk]",
          "[ve:0.2.2]",
          "[length:03:20]",
          "[la:ko]",
        ]);
        return { hugeMinutes, validMs, sectionTag, stdHeader };
      },
      noShrink,
      ({ hugeMinutes, validMs, sectionTag, stdHeader }) => {
        const lrcWithOverflow = `[${hugeMinutes}:00.00] overflow line\n[${formatStamp(validMs)}] valid line`;
        const parsed = readLyricsText(lrcWithOverflow);
        assert.equal(parsed.synced, true);
        assert.equal(parsed.lines.length, 1);
        assert.equal(parsed.lines[0].text, "valid line");
        assert.ok(Number.isFinite(parsed.lines[0].startMs) && parsed.lines[0].startMs >= 0);

        // Plain lyrics: preserve [Chorus: All], strip standard LRC headers, preserve stanzas
        const plainInput = `${stdHeader}\n${sectionTag}\nFirst lyric line\n\nSecond stanza line`;
        const plainParsed = readLyricsText(plainInput);
        assert.equal(plainParsed.synced, false);
        assert.deepEqual(
          plainParsed.lines.map((l) => l.text),
          [sectionTag, "First lyric line", "Second stanza line"],
        );
        assert.equal(plainParsed.lines[2].stanza, true);

        // Round-trip formatPlainLyrics -> readLyricsText
        const rt = readLyricsText(formatPlainLyrics(plainParsed.lines));
        assert.equal(rt.synced, false);
        assert.deepEqual(rt.lines, plainParsed.lines);
        assert.deepEqual(plainLyricLines(plainInput), [sectionTag, "First lyric line", "Second stanza line"]);
      },
    );

    // B53: Expansion bomb exceeding MAX_EXPANDED_LENGTH (1,000,000) returns empty synced lines safely
    const bombTags = "[00:01.00]".repeat(1200);
    const bombBody = "A".repeat(1000);
    const bombParsed = readLyricsText(`${bombTags}${bombBody}`, "");
    assert.equal(bombParsed.synced, false);
    assert.equal(bombParsed.lines.length, 0);
  });

  test("[FE-17][B53] ensureSortedLines, findLineIndex binary vs linear oracle, locate & nextLyricCueMs (including ms < 0)", () => {
    forall(
      "ensureSortedLines sorts monotonically and findLineIndex matches linear oracle on sorted & unsorted arrays",
      400,
      (rng) => {
        const lines = gens.sortedLyricLines(rng, 0, 20);
        const shuffled = rng.bool(0.5) ? rng.shuffle(lines) : lines;
        const ms = rng.weighted<number>([
          [1, () => NaN],
          [1, () => Infinity],
          [1, () => -Infinity],
          [2, () => rng.int(-5000, -1)],
          [6, () => rng.int(0, 120_000)],
        ]);
        return { lines, shuffled, ms };
      },
      noShrink,
      ({ lines, shuffled, ms }) => {
        // Already sorted input returns exact same array reference
        assert.strictEqual(ensureSortedLines(lines), lines);

        const sorted = ensureSortedLines(shuffled);
        assert.equal(sorted.length, shuffled.length);
        for (let i = 1; i < sorted.length; i += 1) {
          assert.ok(sorted[i].startMs >= sorted[i - 1].startMs);
        }

        // Binary path (sorted) & linear fallback (unsorted) both match reference linear oracle
        assert.equal(findLineIndex(sorted, ms), linearFindLineIndex(sorted, ms));
        assert.equal(findLineIndex(shuffled, ms), linearFindLineIndex(shuffled, ms));
      },
    );

    forall(
      "nextLyricCueMs predicts exact first transition > ms (including ms < 0 interlude at t=0) and interludeProgress in [0,1]",
      400,
      (rng) => {
        const rawLines = gens.sortedLyricLines(rng, 1, 12);
        // Ensure strictly ascending startMs and non-overlapping endMs <= next.startMs
        const lines: LyricLine[] = [];
        let cursor = rng.bool(0.35) ? rng.int(4000, 15_000) : rng.int(0, 5000);
        for (let i = 0; i < rawLines.length; i += 1) {
          if (i > 0) cursor += rng.int(500, 10_000);
          lines.push({ startMs: cursor, text: rawLines[i].text });
        }
        for (let i = 0; i < lines.length; i += 1) {
          if (rng.bool(0.5)) {
            const nextStart = lines[i + 1]?.startMs ?? lines[i].startMs + rng.int(1000, 8000);
            const maxEnd = nextStart - 10;
            if (maxEnd > lines[i].startMs + 10) {
              lines[i].endMs = rng.int(lines[i].startMs + 10, maxEnd);
            }
          }
        }
        const maxT = (lines.at(-1)!.endMs ?? lines.at(-1)!.startMs) + 5000;
        const probes = [
          -500,
          -1,
          0,
          ...rng.array(() => rng.int(-2000, maxT), 4, 8),
        ];
        return { lines, probes };
      },
      noShrink,
      ({ lines, probes }) => {
        const sameState = (a: ReturnType<typeof locate>, b: ReturnType<typeof locate>) =>
          a.index === b.index && a.live === b.live && a.interludeBefore === b.interludeBefore;

        // Explicit FE-17 check: ms < 0 with interludeGap(lines, 0) must cue at t = 0
        if (interludeGap(lines, 0)) {
          assert.equal(nextLyricCueMs(lines, -500), 0, "must catch t=0 interlude start when ms < 0");
        }

        for (const ms of probes) {
          const pos = locate(lines, ms);
          assert.ok(
            Number.isFinite(pos.interludeProgress) && pos.interludeProgress >= 0 && pos.interludeProgress <= 1,
            `interludeProgress out of [0,1]: ${pos.interludeProgress}`,
          );
          const cue = nextLyricCueMs(lines, ms);
          if (cue !== null) {
            assert.ok(cue > ms, `cue (${cue}) must be strictly > ms (${ms})`);
            const before = locate(lines, cue - 1);
            const atCue = locate(lines, cue);
            assert.equal(sameState(before, atCue), false, `locate must transition at cue=${cue} (from ms=${ms})`);
            // Check midpoint strictly inside (ms, cue) has no earlier state change
            if (cue - ms > 2) {
              const mid = Math.floor((ms + cue) / 2);
              assert.equal(sameState(pos, locate(lines, mid)), true, `unexpected transition before cue=${cue} at mid=${mid}`);
            }
          } else {
            // No transition after ms
            const later = locate(lines, ms + 100_000);
            assert.equal(sameState(pos, later), true, `unexpected transition after null cue at ms=${ms}`);
          }
        }
      },
    );
  });

  test("[B53] carryTranslations preserves repeated-chorus order and is a no-op when target already has translations", () => {
    forall(
      "carryTranslations chorus order & no-overwrite invariants",
      300,
      (rng) => {
        const chorus = "La la la chorus";
        const from: LyricLine[] = [
          { startMs: 0, text: chorus, translation: "후렴 1" },
          { startMs: 1000, text: "Verse A", translation: "절 A" },
          { startMs: 2000, text: chorus }, // intentionally untranslated 2nd occurrence
          { startMs: 3000, text: chorus, translation: "후렴 3" },
        ];
        const extraCopies = rng.int(1, 5);
        const to: LyricLine[] = Array.from({ length: extraCopies }, (_, i) => ({
          startMs: i * 1000,
          text: i === 1 && rng.bool() ? "LA LA LA, CHORUS!" : chorus,
        }));
        const preTranslated = rng.bool(0.35);
        if (preTranslated) {
          to[rng.int(0, to.length - 1)].translation = "Existing";
        }
        return { from, to, preTranslated };
      },
      noShrink,
      ({ from, to, preTranslated }) => {
        const fromSnapshot = structuredClone(from);
        const res = carryTranslations(from, to);
        assert.deepEqual(from, fromSnapshot, "carryTranslations must not mutate from");

        if (preTranslated) {
          assert.equal(res.carried, 0);
          assert.strictEqual(res.lines, to, "must be a no-op when target already has any translation");
          return;
        }
        // Index 0 -> "후렴 1", Index 1 -> undefined (untranslated slot kept empty), Index 2 -> "후렴 3", Index 3+ -> "후렴 3"
        if (to.length >= 1) assert.equal(res.lines[0].translation, "후렴 1");
        if (to.length >= 2) assert.equal(res.lines[1].translation, undefined);
        for (let i = 2; i < to.length; i += 1) {
          assert.equal(res.lines[i].translation, "후렴 3");
        }
        const expectedCarried = to.length === 1 ? 1 : to.length - 1;
        assert.equal(res.carried, expectedCarried);
      },
    );
  });
});
