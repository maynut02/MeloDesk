import assert from "node:assert/strict";
import { test } from "node:test";
import { trackAnchorTop } from "@/components/tracks/useTrackAnchor";
import type { Track } from "@/lib/song";
import { loadLyricsPages, type SongPage } from "@/pages/lyrics/lyricsPages";

function library(count: number): Track[] {
  return Array.from({ length: count }, (_, i) => ({ videoId: `song-${i}`, title: `곡 ${i}`, artist: "가수", durationSec: null }));
}

function read(tracks: Track[]) {
  return async (limit: number, offset: number): Promise<SongPage> => {
    assert.ok(limit <= 200);
    return { tracks: tracks.slice(offset, offset + limit), total: tracks.length };
  };
}

test("세 번째 페이지를 펼친 채로 수정·삭제·새 저장이 있어도 깊이와 보던 곡의 위치를 복원한다", async () => {
  const tracks = library(150);
  const signal = new AbortController().signal;
  const first = await loadLyricsPages(read(tracks), 50, signal);
  const second = await loadLyricsPages(read(tracks), 100, signal, first);
  const third = await loadLyricsPages(read(tracks), 150, signal, second);
  const start = 93;
  const stride = 72.75;
  const before = { tracks: third.tracks, start, stride, top: start + 131 * stride + 13 };
  const reordered = [tracks[147], ...tracks.slice(0, 147), ...tracks.slice(148)];
  const edited = await loadLyricsPages(read(reordered), 150, signal);
  assert.equal(edited.tracks[132].videoId, tracks[131].videoId);
  assert.equal(trackAnchorTop(before, { tracks: edited.tracks, start, stride }), before.top + stride);
  const less = await loadLyricsPages(read(tracks.slice(1)), 150, signal);
  assert.equal(less.total, 149);
  assert.equal(trackAnchorTop(before, { tracks: less.tracks, start, stride }), before.top - stride);
  const more = await loadLyricsPages(read(library(173)), 150, signal);
  assert.equal(more.tracks.length, 150);
  assert.equal(more.total, 173);
  assert.deepEqual(await loadLyricsPages(read([]), 150, signal), { tracks: [], total: 0 });
});

test("추가 조회 사이에 곡이 삽입되거나 같은 총수에서 순서가 바뀌면 중복·누락 없는 새 범위를 표시한다", async () => {
  const tracks = library(160);
  const signal = new AbortController().signal;
  const previous = await loadLyricsPages(read(tracks), 100, signal);
  for (const updated of [
    tracks.slice(1),
    [tracks[159], ...tracks.slice(0, 159)],
    [{ ...tracks[0], videoId: "new" }, ...tracks],
  ]) {
    const result = await loadLyricsPages(read(updated), 150, signal, previous);
    assert.deepEqual(result.tracks, updated.slice(0, 150));
    assert.equal(result.total, updated.length);
  }
  assert.deepEqual(previous.tracks, tracks.slice(0, 100));
});

test("IPC 한도보다 긴 범위에서 삭제 전후의 페이지를 섞지 않고, 나중 페이지의 오류는 부분 결과를 버린다", async () => {
  const tracks = library(475);
  const after = tracks.slice(3);
  const signal = new AbortController().signal;
  let initial = true;
  const result = await loadLyricsPages((limit, offset) => {
    const source = initial ? tracks : after;
    initial = false;
    return read(source)(limit, offset);
  }, 450, signal);
  assert.deepEqual(result, { tracks: after.slice(0, 450), total: after.length });
  await assert.rejects(loadLyricsPages((limit, offset) => {
    if (offset) throw new Error("다음 조회 실패");
    return read(after)(limit, offset);
  }, 450, signal), /다음 조회 실패/);
});

test("숨김·새 수정으로 취소한 앞선 조회는 늦게 도착해도 완료되거나 다음 범위를 읽지 않는다", async () => {
  const controller = new AbortController();
  const tracks = library(270);
  const { promise: pending, resolve: release } = Promise.withResolvers<SongPage>();
  const stale = loadLyricsPages((_limit, offset) => {
    assert.equal(offset, 0);
    return pending;
  }, 250, controller.signal);
  controller.abort();
  const updated = await loadLyricsPages(read(tracks.slice(1)), 250, new AbortController().signal);
  release({ tracks: tracks.slice(0, 200), total: tracks.length });
  await assert.rejects(stale, { name: "AbortError" });
  assert.deepEqual(updated.tracks, tracks.slice(1, 251));
});

test("기준 곡이 사라지면 이웃으로 옮기고, 머리글이 보일 때와 남은 곡이 없을 때는 스크롤을 건드리지 않는다", () => {
  const tracks = library(8);
  const before = { tracks, start: 120, stride: 73, top: 120 + 4 * 73 + 10 };
  const next = { tracks: [tracks[1], tracks[2], tracks[5], tracks[6]], start: 144, stride: 72 };
  assert.equal(trackAnchorTop(before, next), 144 + 2 * 72 + 10);
  assert.equal(trackAnchorTop({ ...before, top: 100 }, next), null);
  assert.equal(trackAnchorTop(before, { ...next, tracks: [] }), null);
  assert.equal(trackAnchorTop(before, { ...next, tracks: [{ videoId: "unrelated" }] }), null);
});

test("반복 곡은 재생목록 항목 ID로 구분하고, ID가 없을 때만 등장 순서를 따른다", () => {
  const a = { videoId: "same", setVideoId: "a" };
  const b = { videoId: "same", setVideoId: "b" };
  const c = { videoId: "other" };
  const before = { tracks: [a, c, b], start: 50, stride: 70, top: 195 };
  const next = { tracks: [{ ...b }, c, { ...a }], start: 50, stride: 70 };
  assert.equal(trackAnchorTop(before, next), 55);
  const same = { videoId: "same" };
  assert.equal(trackAnchorTop({ ...before, tracks: [same, c, same] }, { ...next, tracks: [same, same, c] }), 125);
});
