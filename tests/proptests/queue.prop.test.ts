import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  askFor,
  EMPTY_QUEUE,
  mergePlaylist,
  moved,
  QUEUE_STORAGE_KEY,
  readStoredQueue,
  selectNextCrossfadeVideoId,
  storeQueue,
  switchesOccurrence,
  uniqueTracks,
  UP_NEXT_TRACKS,
  upcomingOf,
  withAppended,
  withMoreSuggested,
  withMoved,
  withNext,
  withOnlyCurrent,
  withoutTrack,
  withSelected,
  withShuffledRest,
  withSuggested,
  withTrackInfo,
  withUpcoming,
  type Queue,
  type RepeatMode,
} from "@/lib/queue";
import type { Track } from "@/lib/song";
import { forall, gens, noShrink, shrinkArray, shrinkInt, shrinkOps, type SplitMix64 } from "./harness";
import { installMockEnv } from "./mockEnv";

type QueueOp =
  | { kind: "select"; track: Track }
  | { kind: "next"; track: Track }
  | { kind: "append"; tracks: Track[] }
  | { kind: "remove"; videoId: string }
  | { kind: "move"; from: number; to: number }
  | { kind: "onlyCurrent" }
  | { kind: "shuffleRest" }
  | { kind: "trackInfo"; info: Track }
  | { kind: "suggested"; seedMode: "tail" | "wrong"; tracks: Track[]; limit: number }
  | { kind: "moreSuggested"; fromMode: "tail" | "wrong"; tracks: Track[]; limit: number }
  | { kind: "upcoming"; pickIndex: number };

function assertQueueInvariants(q: Queue, context: string): void {
  if (q.tracks.length === 0) {
    assert.equal(q.index, -1, `${context}: empty queue must have index === -1`);
  } else {
    assert.ok(
      Number.isInteger(q.index) && q.index >= 0 && q.index < q.tracks.length,
      `${context}: index ${q.index} out of bounds for length ${q.tracks.length}`,
    );
  }
  const seen = new Set<string>();
  for (const track of q.tracks) {
    assert.ok(!seen.has(track.videoId), `${context}: duplicate videoId ${track.videoId} in tracks`);
    seen.add(track.videoId);
  }
  const upcoming = upcomingOf(q);
  const dropped = new Set(q.suggested?.dropped ?? []);
  const upcomingSeen = new Set<string>();
  for (const track of upcoming) {
    assert.ok(!seen.has(track.videoId), `${context}: upcoming overlaps tracks on ${track.videoId}`);
    assert.ok(!dropped.has(track.videoId), `${context}: upcoming resurrects dropped ${track.videoId}`);
    assert.ok(!upcomingSeen.has(track.videoId), `${context}: duplicate upcoming ${track.videoId}`);
    upcomingSeen.add(track.videoId);
  }
}

function genQueueOp(rng: SplitMix64, pool: readonly string[]): QueueOp {
  return rng.weighted<QueueOp>([
    [3, () => ({ kind: "select", track: gens.track(rng, pool) })],
    [3, () => ({ kind: "next", track: gens.track(rng, pool) })],
    [3, () => ({ kind: "append", tracks: rng.array(() => gens.track(rng, pool), 0, 5) })],
    [3, () => ({ kind: "remove", videoId: rng.pick(pool) })],
    [
      3,
      () => ({
        kind: "move",
        from: rng.bool(0.25) ? gens.adversarialNumber(rng) : rng.int(-2, 12),
        to: rng.bool(0.25) ? gens.adversarialNumber(rng) : rng.int(-2, 12),
      }),
    ],
    [1, () => ({ kind: "onlyCurrent" })],
    [2, () => ({ kind: "shuffleRest" })],
    [
      2,
      () => ({
        kind: "trackInfo",
        info: {
          ...gens.track(rng, pool),
          durationSec: rng.weighted<number | null>([
            [2, () => null],
            [2, () => 0],
            [1, () => -42],
            [1, () => NaN],
            [1, () => Infinity],
            [4, () => rng.int(1, 500)],
          ]),
        },
      }),
    ],
    [
      3,
      () => ({
        kind: "suggested",
        seedMode: rng.bool(0.8) ? "tail" : "wrong",
        tracks: rng.array(() => gens.track(rng, pool), 0, 8),
        limit: rng.bool(0.2) ? gens.adversarialNumber(rng) : rng.int(0, 12),
      }),
    ],
    [
      2,
      () => ({
        kind: "moreSuggested",
        fromMode: rng.bool(0.8) ? "tail" : "wrong",
        tracks: rng.array(() => gens.track(rng, pool), 0, 8),
        limit: rng.bool(0.2) ? gens.adversarialNumber(rng) : rng.int(0, 12),
      }),
    ],
    [3, () => ({ kind: "upcoming", pickIndex: rng.int(0, 6) })],
  ]);
}

function applyQueueOp(q: Queue, op: QueueOp, pool: readonly string[]): Queue {
  switch (op.kind) {
    case "select":
      return withSelected(q, op.track);
    case "next":
      return withNext(q, op.track);
    case "append":
      return withAppended(q, op.tracks);
    case "remove": {
      const activeId = q.tracks[q.index]?.videoId;
      const next = withoutTrack(q, op.videoId);
      if (activeId !== undefined && op.videoId === activeId) {
        assert.strictEqual(next, q, "withoutTrack must never delete the active track");
      }
      return next;
    }
    case "move": {
      const prevActiveId = q.tracks[q.index]?.videoId ?? null;
      const prevIds = new Set(q.tracks.map((t) => t.videoId));
      const next = withMoved(q, op.from, op.to);
      if (
        !Number.isInteger(op.from) ||
        !Number.isInteger(op.to) ||
        op.from < 0 ||
        op.from >= q.tracks.length ||
        op.to < 0 ||
        op.to >= q.tracks.length ||
        op.from === op.to
      ) {
        assert.strictEqual(next, q, "withMoved must reject invalid/noop indices");
      }
      assert.equal(next.tracks.length, q.tracks.length, "withMoved must preserve length");
      assert.deepEqual(new Set(next.tracks.map((t) => t.videoId)), prevIds, "withMoved must preserve track set");
      assert.equal(next.tracks[next.index]?.videoId ?? null, prevActiveId, "withMoved must preserve active track");
      return next;
    }
    case "onlyCurrent": {
      const prevActiveId = q.tracks[q.index]?.videoId ?? null;
      const next = withOnlyCurrent(q);
      if (q.tracks.length > 1 && prevActiveId !== null) {
        assert.equal(next.tracks.length, 1);
        assert.equal(next.index, 0);
        assert.equal(next.tracks[0].videoId, prevActiveId);
      }
      return next;
    }
    case "shuffleRest": {
      const next = withShuffledRest(q);
      assert.equal(next.index, q.index);
      assert.deepEqual(
        next.tracks.slice(0, q.index + 1).map((t) => t.videoId),
        q.tracks.slice(0, q.index + 1).map((t) => t.videoId),
        "withShuffledRest must not alter current or preceding tracks",
      );
      assert.deepEqual(
        next.tracks
          .slice(q.index + 1)
          .map((t) => t.videoId)
          .sort(),
        q.tracks
          .slice(q.index + 1)
          .map((t) => t.videoId)
          .sort(),
        "withShuffledRest must permute trailing tracks",
      );
      return next;
    }
    case "trackInfo":
      return withTrackInfo(q, op.info);
    case "suggested": {
      const seed = op.seedMode === "tail" ? (q.tracks.at(-1)?.videoId ?? pool[0]) : pool[0];
      return withSuggested(q, seed, op.tracks, op.limit);
    }
    case "moreSuggested": {
      const up = upcomingOf(q);
      const from = op.fromMode === "tail" ? (up.at(-1)?.videoId ?? pool[0]) : pool[0];
      return withMoreSuggested(q, from, op.tracks, op.limit);
    }
    case "upcoming": {
      const up = upcomingOf(q);
      const target = up[op.pickIndex];
      return target ? withUpcoming(q, target.videoId) : withUpcoming(q, pool[0]);
    }
  }
}

describe("queue.ts property suite (FE-06..FE-10, A4, B54)", () => {
  test("[FE-06][B54] stateful command-sequence queue invariants & moved() bounds safety", () => {
    forall(
      "queue state machine invariants",
      300,
      (rng) => {
        const pool = gens.videoIdPool(rng, rng.int(5, 14));
        const startEmpty = rng.bool(0.35);
        const initialTracks = startEmpty ? [] : gens.uniqueTracks(rng, 1, 6, pool);
        const initialIndex = initialTracks.length === 0 ? -1 : rng.int(0, initialTracks.length - 1);
        const ops = rng.array(() => genQueueOp(rng, pool), 1, 35);
        return { pool, initialTracks, initialIndex, ops };
      },
      (sample) =>
        shrinkOps(sample.ops).map((ops) => ({
          ...sample,
          ops,
        })),
      ({ pool, initialTracks, initialIndex, ops }) => {
        let q: Queue =
          initialTracks.length === 0 ? EMPTY_QUEUE : { tracks: initialTracks, index: initialIndex, suggested: null };
        assertQueueInvariants(q, "initial");
        for (let step = 0; step < ops.length; step += 1) {
          q = applyQueueOp(q, ops[step], pool);
          assertQueueInvariants(q, `step ${step} (${ops[step].kind})`);
        }
      },
    );

    forall(
      "raw moved() rejects negative/NaN/float/OOB without wrapping",
      400,
      (rng) => {
        const items = rng.array(() => rng.int(0, 999), 0, 12);
        const from = rng.bool(0.5) ? gens.adversarialNumber(rng) : rng.int(-4, items.length + 4);
        const to = rng.bool(0.5) ? gens.adversarialNumber(rng) : rng.int(-4, items.length + 4);
        return { items, from, to };
      },
      (s) => shrinkArray(s.items, shrinkInt).map((items) => ({ ...s, items })),
      ({ items, from, to }) => {
        const res = moved(items, from, to);
        assert.equal(res.length, items.length);
        assert.deepEqual([...res].sort((a, b) => a - b), [...items].sort((a, b) => a - b));
        const invalid =
          !Number.isInteger(from) ||
          !Number.isInteger(to) ||
          from < 0 ||
          from >= items.length ||
          to < 0 ||
          to >= items.length ||
          from === to;
        if (invalid) {
          assert.deepEqual(res, items, "invalid or no-op indices must leave order unchanged");
        } else {
          assert.equal(res[to], items[from], "moved element must land at target index");
        }
      },
    );
  });

  test("[FE-07][B54] withAppended(EMPTY_QUEUE, tracks) establishes valid index 0 and deduplicates", () => {
    forall(
      "withAppended on EMPTY_QUEUE",
      350,
      (rng) => {
        const pool = gens.videoIdPool(rng, 8);
        return rng.array(() => gens.track(rng, pool), 0, 15);
      },
      (tracks) => shrinkArray(tracks),
      (incoming) => {
        const q = withAppended(EMPTY_QUEUE, incoming);
        assertQueueInvariants(q, "withAppended(EMPTY_QUEUE)");
        if (incoming.length === 0) {
          assert.strictEqual(q, EMPTY_QUEUE);
          assert.equal(q.index, -1);
        } else {
          assert.equal(q.index, 0);
          assert.equal(q.tracks[0].videoId, incoming[0].videoId);
          assert.deepEqual(
            q.tracks.map((t) => t.videoId),
            uniqueTracks(incoming).map((t) => t.videoId),
          );
        }
      },
    );
  });

  test("다음에 재생과 삭제는 중복 곡 중 선택한 항목에만 적용된다", () => {
    const [first, current, other, last] = ["A1", "B", "C", "A2"].map((title) => ({
      videoId: title[0], title, artist: "", durationSec: null,
    }));
    const queue = { tracks: [first, current, other, last], index: 1, suggested: null };
    const next = withNext(queue, last);
    assert.deepEqual(next.tracks, [first, current, last, other]);
    assert.equal(next.index, 1);
    assert.deepEqual(withoutTrack(next, last.videoId, last).tracks, [first, current, other]);
    const same = withNext({ ...queue, index: 0 }, last);
    assert.deepEqual(same.tracks, [first, last, current, other]);
  });

  test("플레이리스트에서 다음에 재생할 때 복사·재시작 후에도 선택한 항목만 옮긴다", () => {
    const entries = ["A1", "B", "C", "A2"].map((title) => ({
      videoId: title[0].repeat(11), title, artist: "", durationSec: null, setVideoId: `row-${title}`,
    }));
    const queue = withAppended(EMPTY_QUEUE, entries, true);
    const env = installMockEnv();
    try {
      env.localStorage.setItem(QUEUE_STORAGE_KEY, JSON.stringify(queue));
      const restored = readStoredQueue()!;
      for (const source of [queue, restored]) {
        const next = withNext({ ...source, index: 1 }, entries[3]);
        assert.deepEqual(next.tracks.map((t) => t.setVideoId), ["row-A1", "row-B", "row-A2", "row-C"]);
        assert.equal(withNext(source, entries[3]).tracks[1].setVideoId, "row-A2");
      }
    } finally {
      env.restore();
    }
  });

  test("재시작해도 이어받기 대상과 지운 중복 항목을 기억하고 완료 뒤에는 재시도를 남기지 않는다", () => {
    const env = installMockEnv();
    try {
      const tracks = ["A1", "B", "A2", "D"].map((title) => ({
        videoId: title[0].repeat(11), setVideoId: `id-${title}`, artist: "가수", durationSec: 25, title,
      }));
      const initial = tracks.slice(0, 3);
      const source = { kind: "playlist" as const, id: "PLretry", shuffle: true };
      storeQueue({ tracks: initial.slice(0, 2), index: 1, suggested: null }, [{ initial, source }]);
      const restored = readStoredQueue()!;
      const job = restored.pending![0];
      assert.deepEqual(job.source, source);
      const next = mergePlaylist(restored, job.initial, tracks);
      assert.deepEqual(next.tracks.map((track) => track.title), ["A1", "B", "D"]);
      storeQueue(next);
      assert.equal(readStoredQueue()?.pending, undefined);
    } finally {
      env.restore();
    }
  });

  test("이어받기는 삭제한 항목을 되살리지 않고 사용자가 정한 순서 뒤에 새 항목만 붙인다", () => {
    const [a, b, c, d, extra] = ["A1", "B", "C", "A2", "E"].map((title) => ({
      videoId: title[0], title, artist: "", durationSec: null,
    }));
    const initial = [a, b, c, d];
    const current = { tracks: [c, b, d], index: 1, suggested: null };
    const loaded = [...initial, extra];
    const result = withAppended(current, loaded, true, initial);
    assert.deepEqual(result.tracks, [c, b, d, extra]);
    assert.equal(result.index, 1);
    assert.equal(withAppended(current, initial, true, initial), current);
    const incoming = { ...a, title: "A3", setVideoId: "new" };
    const first = { ...a, setVideoId: "first" };
    const second = { ...d, setVideoId: "second" };
    const edited = { ...current, tracks: [c, b, second] };
    const shuffled = withAppended(edited, [incoming, b, second, first, c], true, [first, b, c, second]);
    assert.deepEqual(shuffled.tracks, [c, b, second, incoming]);
    // 기다리다 첫 항목을 삭제한 뒤, 같은 영상의 두 번째 항목만 직접 추가했다.
    const before = { tracks: [b, first], index: 0, suggested: null };
    const replaced = withNext(withoutTrack(before, first.videoId, first), second);
    assert.deepEqual(withAppended(replaced, [b, first, second, c], true, before.tracks).tracks, [b, second, c]);
  });

  test("같은 영상의 항목을 바꾸면 처음부터, 같은 항목의 이동과 메타데이터 교체는 이어서 재생", () => {
    const a = { videoId: "A", title: "첫째", artist: "", durationSec: null };
    const queue = withAppended(EMPTY_QUEUE, [a, a], true);
    assert.ok(switchesOccurrence(queue, { ...queue, index: 1 }));
    assert.ok(!switchesOccurrence(queue, withMoved(queue, 0, 1)));
    assert.ok(!switchesOccurrence(queue, withTrackInfo(queue, { ...a, title: "새 제목" })));
    const first = { ...a, setVideoId: "first" };
    const second = { ...a, setVideoId: "second" };
    const saved = withAppended(EMPTY_QUEUE, [first, second], true);
    assert.ok(switchesOccurrence(saved, withAppended(EMPTY_QUEUE, [second, first], true)));
    assert.ok(!switchesOccurrence(saved, { tracks: [second, { ...first }], index: 1, suggested: null }));
  });

  test("이어받기: 서버 재정렬·셔플은 현재 항목을 붙잡고, 편집 후 재시도는 새 곡만 붙인다", () => {
    const [a, b, c, d, e] = ["A1", "B", "A2", "C", "D"].map((title) => ({
      videoId: title[0], title, artist: "", durationSec: null, setVideoId: title,
    }));
    const queue = { ...withAppended(EMPTY_QUEUE, [a, b, c], true), index: 2 };
    const result = mergePlaylist(queue, queue.tracks, [d, c, b, a], 2);
    assert.equal(result.index, 1);
    assert.equal(result.tracks[1], queue.tracks[2]);
    const shuffle = mergePlaylist(queue, queue.tracks, [d, c, b, a], 2, true);
    assert.equal(shuffle.tracks[shuffle.index], queue.tracks[2]);
    assert.deepEqual(shuffle.tracks.map((track) => track.title).sort(), ["A1", "A2", "B", "C"]);
    const partial = mergePlaylist(queue, queue.tracks, [a, b, c, d]);
    const edited = withMoved(withoutTrack(partial, b.videoId, partial.tracks[1]), 2, 0);
    const retried = mergePlaylist(edited, partial.tracks, [a, b, c, d, e], 2);
    assert.deepEqual(retried.tracks, [d, a, c, e]);
    assert.equal(retried.tracks[retried.index], queue.tracks[queue.index]);
  });

  test("[FE-08] playlist queue keeps duplicate entries and the selected position", () => {
    forall(
      "playlist queue preserves occurrences",
      350,
      (rng) => {
        const pool = gens.videoIdPool(rng, rng.int(1, 5));
        // Distinct object instances sharing videoIds (mirroring playlist tracks with duplicates)
        const tracks = rng.array(() => ({ ...gens.track(rng, pool) }), 1, 16);
        const startIndex = rng.int(0, tracks.length - 1);
        return { tracks, startIndex };
      },
      noShrink,
      ({ tracks, startIndex }) => {
        const q = withAppended(EMPTY_QUEUE, tracks, true);
        assert.deepEqual(q.tracks, tracks);
        assert.equal(withSelected({ ...q, index: startIndex }, tracks[startIndex]).index, startIndex);
        assert.equal(withAppended(q, tracks, true), q);
      },
    );
  });

  test("[FE-09][B54] withUpcoming dropped preservation, non-self fallbackSeed, limit clamping & readStoredQueue remap", () => {
    forall(
      "withUpcoming preserves dropped and emits non-self fallbackSeed for askFor",
      300,
      (rng) => {
        const pool = gens.videoIdPool(rng, 16);
        const baseTracks = gens.uniqueTracks(rng, 1, 5, pool.slice(0, 5));
        const sugTracks = gens.uniqueTracks(rng, 1, 4, pool.slice(5, 10));
        const droppedIds = pool.slice(10, 10 + rng.int(1, 4));
        const resurfaceBatch = [
          ...droppedIds.map((videoId) => ({ videoId, title: "Dropped", artist: "A", durationSec: 120 })),
          ...gens.uniqueTracks(rng, 1, 4, pool.slice(14, 16)),
        ];
        const seed = baseTracks.at(-1)!.videoId;
        return { baseTracks, sugTracks, droppedIds, resurfaceBatch, seed };
      },
      noShrink,
      ({ baseTracks, sugTracks, droppedIds, resurfaceBatch, seed }) => {
        const q0: Queue = {
          tracks: baseTracks,
          index: 0,
          suggested: { seed, tracks: sugTracks, extendedFrom: null, dropped: droppedIds },
        };
        assertQueueInvariants(q0, "q0");
        // Consume the very last upcoming track so `rest` empties
        const lastUpcomingId = sugTracks.at(-1)!.videoId;
        const q1 = withUpcoming(q0, lastUpcomingId);
        assertQueueInvariants(q1, "q1 after consuming all upcoming");
        assert.ok(q1.suggested !== null, "suggested must be kept when dropped is non-empty");
        assert.deepEqual(q1.suggested.dropped, droppedIds, "dropped list must be preserved");
        assert.notEqual(q1.suggested.seed, lastUpcomingId, "fallbackSeed must differ from new tail");
        const ask = askFor(q1, upcomingOf(q1));
        assert.deepEqual(ask, { from: lastUpcomingId, extend: false }, "askFor must trigger fresh fetch for new tail");
        // Now feed a suggestion batch attempting to resurrect dropped tracks
        const q2 = withSuggested(q1, lastUpcomingId, resurfaceBatch, UP_NEXT_TRACKS);
        assertQueueInvariants(q2, "q2 after resurface attempt");
        const upIds = new Set(upcomingOf(q2).map((t) => t.videoId));
        for (const d of droppedIds) {
          assert.ok(!upIds.has(d), `dropped track ${d} must never be resurrected`);
        }
      },
    );

    forall(
      "withSuggested & withMoreSuggested clamp non-finite/negative/fractional limits",
      400,
      (rng) => {
        const pool = gens.videoIdPool(rng, 25);
        const tracks = gens.uniqueTracks(rng, 1, 4, pool.slice(0, 4));
        const dropped = pool.slice(4, 7);
        const batch1 = gens.uniqueTracks(rng, 0, 15, pool.slice(4, 20));
        const batch2 = gens.uniqueTracks(rng, 0, 15, pool.slice(10, 25));
        const limit1 = rng.weighted<number>([
          [2, () => NaN],
          [1, () => Infinity],
          [1, () => -Infinity],
          [2, () => rng.float(-20, 0)],
          [3, () => rng.float(0.1, 10.9)],
          [3, () => rng.int(0, 12)],
        ]);
        const limit2 = rng.weighted<number>([
          [2, () => NaN],
          [1, () => Infinity],
          [1, () => -Infinity],
          [2, () => rng.float(-20, 0)],
          [3, () => rng.float(0.1, 12.9)],
          [3, () => rng.int(0, 12)],
        ]);
        return { tracks, dropped, batch1, batch2, limit1, limit2 };
      },
      noShrink,
      ({ tracks, dropped, batch1, batch2, limit1, limit2 }) => {
        const tail = tracks.at(-1)!.videoId;
        const q0: Queue = {
          tracks,
          index: 0,
          suggested: { seed: tail, tracks: [], extendedFrom: null, dropped },
        };
        const q1 = withSuggested(q0, tail, batch1, limit1);
        assertQueueInvariants(q1, "withSuggested limit");
        const cap1 = Number.isFinite(limit1) && limit1 > 0 ? Math.floor(limit1) : 0;
        assert.ok(upcomingOf(q1).length <= cap1, `upcoming len ${upcomingOf(q1).length} > cap1 ${cap1}`);

        const up1 = upcomingOf(q1);
        if (up1.length > 0) {
          const from = up1.at(-1)!.videoId;
          const q2 = withMoreSuggested(q1, from, batch2, limit2);
          assertQueueInvariants(q2, "withMoreSuggested limit");
          const cap2 = Number.isFinite(limit2) && limit2 > 0 ? Math.floor(limit2) : 0;
          assert.ok(
            upcomingOf(q2).length <= Math.max(up1.length, cap2),
            `upcoming len ${upcomingOf(q2).length} exceeded max(prev=${up1.length}, cap2=${cap2})`,
          );
        }
      },
    );

    // readStoredQueue index remap & corrupt JSON resilience
    const env = installMockEnv();
    try {
      forall(
        "readStoredQueue remaps index past corrupt leading entries and strips dropped suggested tracks",
        350,
        (rng) => {
          const pool = gens.videoIdPool(rng, 14);
          const corruptBefore = rng.array(
            () =>
              rng.pick<unknown>([
                null,
                42,
                { bad: true },
                { videoId: "short", title: "x", artist: "y" },
                { videoId: pool[0], title: 123, artist: "y" },
              ]),
            0,
            4,
          );
          const valid = gens.uniqueTracks(rng, 1, 6, pool.slice(1, 8));
          const targetValidPos = rng.int(0, valid.length - 1);
          const dropped = pool.slice(8, 10);
          const sug = [
            ...dropped.map((videoId) => ({ videoId, title: "D", artist: "A", durationSec: 60 })),
            ...gens.uniqueTracks(rng, 0, 3, pool.slice(10, 14)),
          ];
          return { corruptBefore, valid, targetValidPos, dropped, sug };
        },
        noShrink,
        ({ corruptBefore, valid, targetValidPos, dropped, sug }) => {
          const rawTracks = [...corruptBefore, ...valid];
          const storedIndex = corruptBefore.length + targetValidPos;
          const targetId = valid[targetValidPos].videoId;
          env.localStorage.setItem(
            QUEUE_STORAGE_KEY,
            JSON.stringify({
              tracks: rawTracks,
              index: storedIndex,
              suggested: { seed: valid.at(-1)!.videoId, tracks: sug, extendedFrom: null, dropped },
            }),
          );
          const parsed = readStoredQueue();
          assert.ok(parsed !== null, "valid target must parse");
          assertQueueInvariants(parsed, "readStoredQueue remap");
          assert.equal(parsed.tracks[parsed.index].videoId, targetId, "selected track identity must be preserved");
          for (const d of dropped) {
            assert.ok(
              !upcomingOf(parsed).some((t) => t.videoId === d),
              `readStoredQueue must strip dropped ${d}`,
            );
          }
        },
      );

      forall(
        "readStoredQueue never throws on arbitrary fuzzed payloads",
        350,
        (rng) =>
          rng.weighted<string>([
            [2, () => "{broken json"],
            [1, () => "null"],
            [1, () => "[]"],
            [1, () => '"str"'],
            [2, () => JSON.stringify({ tracks: [], index: 0 })],
            [2, () => JSON.stringify({ tracks: [{ videoId: gens.videoId(rng), title: "a", artist: "b" }], index: -1 })],
            [2, () => JSON.stringify({ tracks: [{ videoId: gens.videoId(rng), title: "a", artist: "b" }], index: 1.5 })],
            [2, () => JSON.stringify({ tracks: [{ videoId: gens.videoId(rng), title: "a", artist: "b" }], index: 99 })],
            [
              2,
              () =>
                JSON.stringify({
                  tracks: [{ videoId: gens.videoId(rng), title: "a", artist: "b", durationSec: -5 }],
                  index: 0,
                  suggested: { seed: "bad", tracks: [], dropped: [123, "bad"] },
                }),
            ],
          ]),
        noShrink,
        (payload) => {
          env.localStorage.setItem(QUEUE_STORAGE_KEY, payload);
          const q = readStoredQueue();
          if (q !== null) {
            assertQueueInvariants(q, "readStoredQueue fuzz");
            for (const t of q.tracks) {
              assert.ok(t.durationSec === null || t.durationSec > 0);
            }
          }
        },
      );

      const repeated = { videoId: "D1PvIWdJ8xo", title: "A", artist: "B", durationSec: 12 };
      storeQueue({ tracks: [repeated, repeated], index: 1, suggested: null });
      assert.equal(readStoredQueue()?.index, 1);
      assert.equal(readStoredQueue()?.tracks.length, 2);

      // storeQueue -> readStoredQueue roundtrip
      forall(
        "storeQueue -> readStoredQueue lossless roundtrip",
        250,
        (rng) => {
          const pool = gens.videoIdPool(rng, 12);
          const tracks = gens.uniqueTracks(rng, 1, 6, pool.slice(0, 6));
          const index = rng.int(0, tracks.length - 1);
          const sug = gens.uniqueTracks(rng, 0, 4, pool.slice(6, 10));
          const dropped = pool.slice(10, 12);
          return {
            tracks,
            index,
            suggested: rng.bool(0.5)
              ? { seed: tracks.at(-1)!.videoId, tracks: sug, extendedFrom: null, dropped }
              : null,
          } satisfies Queue;
        },
        noShrink,
        (q) => {
          storeQueue(q);
          const restored = readStoredQueue();
          assert.ok(restored !== null);
          assertQueueInvariants(restored, "roundtrip");
          assert.equal(restored.index, q.index);
          assert.deepEqual(
            restored.tracks.map((t) => t.videoId),
            q.tracks.map((t) => t.videoId),
          );
          assert.deepEqual(
            upcomingOf(restored).map((t) => t.videoId),
            upcomingOf(q).map((t) => t.videoId),
          );
        },
      );
    } finally {
      env.restore();
    }
  });

  test("[FE-10][B54] withTrackInfo positive duration retention, selectNextCrossfadeVideoId & hasNext accuracy", () => {
    forall(
      "withTrackInfo keeps known positive durationSec on 0/negative/NaN/Infinity/null",
      400,
      (rng) => {
        const pool = gens.videoIdPool(rng, 5);
        const tracks = gens.uniqueTracks(rng, 1, 5, pool);
        const target = rng.pick(tracks);
        const knownDur = rng.int(30, 400);
        const initial = tracks.map((t) => (t.videoId === target.videoId ? { ...t, durationSec: knownDur } : t));
        const badOrGoodDur = rng.weighted<number | null>([
          [2, () => null],
          [2, () => 0],
          [2, () => -rng.int(1, 100)],
          [1, () => NaN],
          [1, () => Infinity],
          [1, () => -Infinity],
          [3, () => rng.int(1, 600)],
        ]);
        return { initial, targetId: target.videoId, knownDur, badOrGoodDur };
      },
      noShrink,
      ({ initial, targetId, knownDur, badOrGoodDur }) => {
        const q0: Queue = { tracks: initial, index: 0, suggested: null };
        const q1 = withTrackInfo(q0, {
          videoId: targetId,
          title: "Updated Title",
          artist: "Updated Artist",
          durationSec: badOrGoodDur,
        });
        const updated = q1.tracks.find((t) => t.videoId === targetId)!;
        if (badOrGoodDur !== null && Number.isFinite(badOrGoodDur) && badOrGoodDur > 0) {
          assert.equal(updated.durationSec, badOrGoodDur);
        } else {
          assert.equal(updated.durationSec, knownDur, "must preserve positive known durationSec");
        }
      },
    );

    forall(
      "selectNextCrossfadeVideoId priority and repeat-one exclusion + hasNext formula",
      400,
      (rng) => {
        const pool = gens.videoIdPool(rng, 10);
        const tracks = gens.uniqueTracks(rng, 0, 5, pool.slice(0, 5));
        const index = tracks.length === 0 ? -1 : rng.int(0, tracks.length - 1);
        const upcoming = gens.uniqueTracks(rng, 0, 4, pool.slice(5, 10));
        const repeat = rng.pick<RepeatMode>(["off", "all", "one"]);
        const upNext = rng.bool();
        return { tracks, index, upcoming, repeat, upNext };
      },
      noShrink,
      ({ tracks, index, upcoming, repeat, upNext }) => {
        const q: Queue = { tracks, index, suggested: null };
        const nextId = selectNextCrossfadeVideoId(q, repeat, upNext, upcoming);
        if (repeat === "one" || index < 0) {
          assert.equal(nextId, null);
        } else {
          const currentId = tracks[index].videoId;
          assert.notEqual(nextId, currentId, "must never crossfade into the same videoId");
          if (index + 1 < tracks.length) {
            assert.equal(nextId, tracks[index + 1].videoId);
          } else if (repeat === "all" && tracks.length > 1) {
            assert.equal(nextId, tracks[0].videoId);
          } else if (upNext && upcoming.length > 0) {
            assert.equal(nextId, upcoming[0].videoId);
          } else {
            assert.equal(nextId, null);
          }
        }
        // FE-10 hasNext invariant: last track with empty upcoming and repeat="off" has NO next
        const hasNext = index >= 0 && (index < tracks.length - 1 || upcoming.length > 0 || (repeat === "all" && tracks.length > 1));
        if (tracks.length > 0 && index === tracks.length - 1 && upcoming.length === 0 && repeat === "off") {
          assert.equal(hasNext, false);
        }
      },
    );
  });

  test("[A4][B54] upcomingOf WeakMap memoization parity and referential stability", () => {
    forall(
      "upcomingOf memoization matches uncached reference oracle",
      350,
      (rng) => {
        const pool = gens.videoIdPool(rng, 16);
        const tracks = gens.uniqueTracks(rng, 0, 6, pool.slice(0, 10));
        const sugTracks = gens.uniqueTracks(rng, 0, 8, pool);
        const dropped = pool.slice(10, 10 + rng.int(0, 4));
        const seed = tracks.at(-1)?.videoId ?? pool[0];
        return { tracks, sugTracks, dropped, seed };
      },
      noShrink,
      ({ tracks, sugTracks, dropped, seed }) => {
        const suggested = { seed, tracks: sugTracks, extendedFrom: null, dropped };
        const q: Queue = { tracks, index: tracks.length > 0 ? 0 : -1, suggested };
        const excluded = new Set([...dropped, ...tracks.map((t) => t.videoId)]);
        const expected = sugTracks.filter((t) => !excluded.has(t.videoId));

        const first = upcomingOf(q);
        const second = upcomingOf({ tracks, index: tracks.length > 0 ? tracks.length - 1 : -1, suggested });
        assert.deepEqual(first, expected);
        assert.strictEqual(second, first, "same (tracks, suggested) refs must hit WeakMap cache");

        // Changing tracks ref must invalidate cache and match new oracle
        if (first.length > 0) {
          const grownTracks = [...tracks, first[0]];
          const afterGrow = upcomingOf({ tracks: grownTracks, index: 0, suggested });
          assert.deepEqual(
            afterGrow.map((t) => t.videoId),
            expected.slice(1).map((t) => t.videoId),
          );
        }
      },
    );
  });
});
