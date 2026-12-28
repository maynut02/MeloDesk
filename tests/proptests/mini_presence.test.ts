import assert from "node:assert/strict";
import { test } from "node:test";
import {
  markLyricsPresence,
  markLyricsRestored,
  markLyricsSaved,
  readPlaybackSong,
  useHasLyrics,
  useLyricsRevision,
} from "@/lib/lyricsPresence";
import { IDLE_PLAYER, playbackMessages, type PlayerState } from "@/lib/player";
import type { Lyrics, Song } from "@/lib/song";
import { listenForQueueLogin, requestQueueLogin } from "@/mini/miniLogin";
import { watchMiniSong } from "@/mini/miniSong";
import { installMockEnv, mountExternalStore } from "./mockEnv";

function song(videoId: string, text?: string): Song {
  return {
    videoId, title: "노래", artist: "가수", artists: [], artTrack: false,
    lyricsSynced: true, lines: text ? [{ startMs: 0, text }] : [],
    lyricsVersion: text ? 1 : null,
  };
}

test("대량 복원한 검색 줄은 500개 캐시에서 밀려도 마지막 구독이 끝날 때까지 유지된다", () => {
  const env = installMockEnv();
  const ids = Array.from({ length: 640 }, (_, i) => `row${String(i).padStart(8, "0")}`);
  const rows = ids.map((id) => mountExternalStore(() => useHasLyrics(id, false)));
  const duplicate = mountExternalStore(() => useHasLyrics(ids[0], false));
  const unrelated = mountExternalStore(() => useHasLyrics("other-track", false));
  const revision = mountExternalStore(useLyricsRevision);
  try {
    markLyricsRestored(ids);
    assert.equal(revision.notifications, 1);
    assert.ok(rows.every((row) => row.read() && row.notifications === 1));
    duplicate.unmount();
    for (let i = 0; i < 510; i += 1) markLyricsPresence(`later-${i}`, true);
    assert.ok(rows.every((row) => row.read() && row.notifications === 1));
    markLyricsSaved(ids[1], false);
    markLyricsPresence(ids[1], true);
    assert.equal(rows[1].read(), false, "삭제 전 검색 응답을 늦게 받아도 복구되지 않는다");
    assert.equal(rows[1].notifications, 2);
    assert.equal(unrelated.notifications, 0);
    assert.equal(revision.notifications, 2);
  } finally {
    for (const row of rows) row.unmount();
    unrelated.unmount();
    revision.unmount();
    env.restore();
  }
  const remounted = mountExternalStore(() => useHasLyrics(ids[0], false));
  assert.equal(remounted.read(), false, "구독이 사라지면 오래된 복원 기록을 따로 보관하지 않는다");
  remounted.unmount();
});

test("가사 저장과 겹친 songs:get을 reload가 공유해도 저장 전 응답은 버리고 최신 곡만 읽는다", async () => {
  const env = installMockEnv();
  const id = "pendingSave";
  const row = mountExternalStore(() => useHasLyrics(id, false));
  try {
    const stale = Promise.withResolvers<Song>();
    let reads = 0;
    env.bridge.onInvoke("songs:get", async () => ({ ok: true, value: ++reads === 1 ? await stale.promise : song(id, "새 가사") }));
    let current = 1;
    const old = readPlaybackSong(id, () => current === 1);
    markLyricsSaved(id, true);
    current = 2;
    const reload = readPlaybackSong(id, () => current === 2);
    stale.resolve(song(id));
    assert.equal(await old, undefined);
    assert.equal((await reload)?.lines[0]?.text, "새 가사");
    assert.equal(reads, 2);
    assert.equal(row.read(), true);
    assert.equal(row.notifications, 1);
  } finally {
    row.unmount();
    env.restore();
  }
});

test("복원 중 재생 대상을 바꾸면 늦은 응답이 캐시에서 밀린 곡의 표시를 뒤집거나 다시 요청하지 않는다", async () => {
  const env = installMockEnv();
  const id = "oldPlayback";
  const row = mountExternalStore(() => useHasLyrics(id, false));
  try {
    const pending = Promise.withResolvers<Song>();
    env.bridge.onInvoke("songs:get", async () => ({ ok: true, value: await pending.promise }));
    let current = true;
    const old = readPlaybackSong(id, () => current);
    current = false;
    markLyricsRestored([id, ...Array.from({ length: 520 }, (_, i) => `restore-${i}`)]);
    pending.resolve(song(id));
    assert.equal(await old, undefined);
    assert.equal(row.read(), true);
    assert.equal(env.bridge.calls.filter(({ channel }) => channel === "songs:get").length, 1);
  } finally {
    row.unmount();
    env.restore();
  }
});

test("메인에서 A → B → A로 돌아와 처음 A의 읽기를 공유해도 B에서 삭제한 A 가사는 되살아나지 않는다", async () => {
  const env = installMockEnv();
  const id = "mainReturnA";
  const row = mountExternalStore(() => useHasLyrics(id, true));
  try {
    const pending = Promise.withResolvers<Song>();
    let reads = 0;
    env.bridge.onInvoke("songs:get", async (videoId) => ({
      ok: true, value: videoId === id && ++reads === 1 ? await pending.promise : song(videoId),
    }));
    let current = 1;
    const first = readPlaybackSong(id, () => current === 1);
    current = 2;
    await readPlaybackSong("mainReturnB", () => current === 2);
    markLyricsSaved(id, false);
    current = 3;
    const latest = readPlaybackSong(id, () => current === 3);
    pending.resolve(song(id, "삭제된 가사"));
    assert.equal(await first, undefined);
    assert.deepEqual((await latest)?.lines, []);
    assert.equal(reads, 2);
    assert.equal(row.read(), false);
  } finally {
    row.unmount();
    env.restore();
  }
});

test("프로필이 다른 미니 창에 다시 들어가면 저장소 알림 없이도 로컬 가사만 갱신한다", async () => {
  const env = installMockEnv();
  const id = "miniReentry";
  const displayed: (string | undefined)[] = [];
  const watcher = watchMiniSong(id, true, (song) => displayed.push(song.lines[0]?.text));
  try {
    env.bridge.onInvoke("songs:get", () => ({ ok: true, value: song(id, "이전 가사") }));
    env.bridge.onInvoke("lyrics:stored", () => ({
      ok: true, value: { lyricsVersion: 2, lyrics: { synced: true, source: "manual", lines: [{ startMs: 0, text: "바뀐 가사" }] } },
    }));
    await watcher.refresh();
    await watcher.refresh();
    await watcher.refresh(true);
    assert.deepEqual(displayed, ["이전 가사", "바뀐 가사"]);
    assert.equal(env.bridge.calls.filter(({ channel }) => channel === "songs:get").length, 1);
    assert.equal(env.bridge.calls.filter(({ channel }) => channel === "lyrics:stored").length, 1);
  } finally {
    watcher.stop();
    env.restore();
  }
});

test("미니에서 A → B → A로 돌아와 처음 A의 곡 조회를 공유하면 B에서 복원한 A의 로컬 가사만 표시한다", async () => {
  const env = installMockEnv();
  const id = "miniReturnA";
  const displayed: (string | undefined)[] = [];
  const pending = Promise.withResolvers<Song>();
  const first = watchMiniSong(id, true, (value) => displayed.push(value.lines[0]?.text));
  try {
    env.bridge.onInvoke("songs:get", async (videoId) => ({ ok: true, value: videoId === id ? await pending.promise : song(videoId, "B") }));
    env.bridge.onInvoke("lyrics:stored", () => ({
      ok: true, value: { lyricsVersion: 2, lyrics: { synced: true, source: "manual", lines: [{ startMs: 0, text: "복원한 A" }] } },
    }));
    const old = first.refresh();
    first.stop();
    const other = watchMiniSong("miniReturnB", true, (value) => displayed.push(value.lines[0]?.text));
    await other.refresh();
    markLyricsRestored([id]);
    other.stop();
    const last = watchMiniSong(id, true, (value) => displayed.push(value.lines[0]?.text));
    const latest = last.refresh();
    pending.resolve(song(id, "이전 A"));
    await Promise.all([old, latest]);
    last.stop();
    assert.deepEqual(displayed, ["B", "복원한 A"]);
    assert.deepEqual(env.bridge.calls.map(({ channel }) => channel), ["songs:get", "songs:get", "lyrics:stored"]);
  } finally {
    env.restore();
  }
});

test("미니에서 떠난 A의 가사 조회까지 공유되면 그 응답을 버리고 변경된 스냅샷을 다시 읽는다", async () => {
  const env = installMockEnv();
  const id = "miniStoredA";
  const displayed: (string | undefined)[] = [];
  const pending = Promise.withResolvers<void>();
  const first = watchMiniSong(id, true, (value) => displayed.push(value.lines[0]?.text));
  try {
    let reads = 0;
    env.bridge.onInvoke("songs:get", () => ({ ok: true, value: song(id, "A") }));
    env.bridge.onInvoke("lyrics:stored", async () => {
      if (++reads === 1) {
        await pending.promise;
        return { ok: true, value: { lyricsVersion: 2, lyrics: { synced: true, source: "manual", lines: [{ startMs: 0, text: "옛 가사" }] } } };
      }
      return { ok: true, value: { lyricsVersion: 3, lyrics: null } };
    });
    await first.refresh();
    markLyricsSaved(id, true);
    const old = first.refresh();
    first.stop();
    const last = watchMiniSong(id, true, (value) => displayed.push(value.lines[0]?.text));
    await last.refresh();
    markLyricsSaved(id, false);
    const latest = last.refresh();
    pending.resolve();
    await Promise.all([old, latest]);
    last.stop();
    assert.deepEqual(displayed, ["A", "A", undefined]);
    assert.equal(reads, 2);
  } finally {
    env.restore();
  }
});

test("절전 중 빠진 저장·삭제·백업 복원은 미니 재진입 때 해당 곡의 로컬 가사만 다시 받는다", async () => {
  const env = installMockEnv();
  const id = "miniPlaying";
  const displayed: (string | undefined)[] = [];
  const mini = watchMiniSong(id, true, (value) => displayed.push(value.lines[0]?.text));
  try {
    let lyrics: Lyrics | null = { synced: true, lines: [{ startMs: 0, text: "저장" }] };
    env.bridge.onInvoke("songs:get", () => ({ ok: true, value: song(id, "처음") }));
    let lyricsVersion = 1;
    env.bridge.onInvoke("lyrics:stored", () => ({
      ok: true, value: { lyricsVersion: ++lyricsVersion, lyrics: lyrics && { ...lyrics, source: "manual" } },
    }));
    await mini.refresh();
    markLyricsSaved("다른 곡", true);
    await mini.refresh();
    markLyricsSaved(id, true);
    markLyricsSaved("다른 곡", false);
    await mini.refresh();
    await mini.refresh();
    lyrics = null;
    markLyricsSaved(id, false);
    await mini.refresh();
    lyrics = { synced: true, lines: [{ startMs: 2000, text: "두 번째" }, { startMs: 0, text: "복원" }] };
    markLyricsRestored([id, ...Array.from({ length: 550 }, (_, i) => `bulk-${i}`)]);
    await mini.refresh();
    assert.deepEqual(displayed, ["처음", "저장", undefined, "복원"]);
    assert.deepEqual(env.bridge.calls.map(({ channel }) => channel), ["songs:get", "lyrics:stored", "lyrics:stored", "lyrics:stored"]);
  } finally {
    mini.stop();
    env.restore();
  }
});

test("미니 가사를 읽는 동안 다시 삭제하면 이전 버전이 화면에 도착하지 않는다", async () => {
  const env = installMockEnv();
  const id = "miniPending";
  const displayed: (string | undefined)[] = [];
  const mini = watchMiniSong(id, true, (value) => displayed.push(value.lines[0]?.text));
  try {
    const pending = Promise.withResolvers<Lyrics>();
    let reads = 0;
    env.bridge.onInvoke("songs:get", () => ({ ok: true, value: song(id, "기존") }));
    env.bridge.onInvoke("lyrics:stored", async () => ({
      ok: true, value: { lyricsVersion: ++reads + 1, lyrics: reads === 1 ? { ...await pending.promise, source: "manual" } : null },
    }));
    await mini.refresh();
    markLyricsSaved(id, true);
    const first = mini.refresh();
    markLyricsSaved(id, false);
    await mini.refresh();
    pending.resolve({ synced: true, lines: [{ startMs: 0, text: "삭제 전" }] });
    await first;
    assert.deepEqual(displayed, ["기존", undefined]);
    assert.equal(reads, 2);
  } finally {
    mini.stop();
    env.restore();
  }
});

test("미니 큐의 계정 연결 요청은 같은 곡의 계정 오류만 허용하고 로그인 실패를 요청 창에 알린다", async () => {
  const env = installMockEnv();
  const id = "accountSong";
  const state: PlayerState = { ...IDLE_PLAYER, videoId: id, status: "error", error: "account" };
  const stop = listenForQueueLogin(() => state);
  try {
    env.bridge.onInvoke("player:connect", () => ({ ok: true, value: null }));
    await assert.rejects(requestQueueLogin("otherSongId"), { message: playbackMessages.loginFailed });
    state.error = "offline";
    await assert.rejects(requestQueueLogin(id), { message: playbackMessages.loginFailed });
    assert.equal(env.bridge.calls.length, 0);
    state.error = "account";
    await requestQueueLogin(id);
    env.bridge.onInvoke("player:connect", () => ({ ok: false, error: "로그인 실패" }));
    await assert.rejects(requestQueueLogin(id), { message: playbackMessages.loginFailed });
    assert.deepEqual(env.bridge.calls.map(({ channel }) => channel), ["player:connect", "player:connect"]);
  } finally {
    stop();
    env.restore();
  }
});
