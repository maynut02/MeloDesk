import assert from "node:assert/strict";
import { test } from "node:test";
import { playbackMessages, recoveryLabel, type PlaybackError } from "@/lib/player";
import { allSearchState, requiresSearchAccount } from "@/lib/search";

test("비로그인 검색에서는 전체와 노래 탭만 바로 볼 수 있다", () => {
  for (const tab of ["all", "songs"] as const) assert.equal(requiresSearchAccount(tab), false);
  for (const tab of ["videos", "artists", "albums", "playlists"] as const) assert.equal(requiresSearchAccount(tab), true);
});

test("전체 탭은 빈 결과와 실패를 구별하고 한쪽의 검색 결과를 유지한다", () => {
  const ready = <T>(value: T) => ({ state: "ready" as const, value });
  const failed = { state: "failed" as const, retry: () => undefined };
  const track = { videoId: "song", title: "곡", artist: "가수", durationSec: null, hasLyrics: false };
  const empty = ready({ results: [], hasMore: false });
  const songs = ready({ results: [track], hasMore: false });
  const music = { videos: [track], artists: [], albums: [], playlists: [] };
  assert.equal(allSearchState(empty, ready(null)), "ready");
  assert.equal(allSearchState(failed, ready(null)), "failed");
  assert.equal(allSearchState(failed, { state: "loading" }), "loading");
  assert.equal(allSearchState(failed, failed), "failed");
  assert.equal(allSearchState(failed, ready(music)), "partial");
  assert.equal(allSearchState(songs, failed), "partial");
  assert.equal(allSearchState(songs, ready({ ...music, failedSections: ["albums"] })), "partial");
  assert.equal(allSearchState(songs, ready(music)), "ready");
});

test("재생 오류별로 이유를 표시하고 계정이 필요할 때만 연결을 제안한다", () => {
  for (const error of Object.keys(playbackMessages) as PlaybackError[]) {
    assert.ok(playbackMessages[error].trim());
    assert.equal(recoveryLabel(error), error === "account" ? "계정 연결" : "다시 시도");
  }
});
