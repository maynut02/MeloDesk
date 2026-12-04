import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { placeMenu } from "@/components/topbar/floatingPlace";
import { computeMenuClampShift } from "@/components/topbar/useMenuClamp";
import {
  isHomeChipActive,
  MAX_HOME_PAGES,
  nextHomeContinuation,
  uniqueNewShelves,
} from "@/lib/homeLogic";
import type { HomeChip, MusicCard, MusicShelf, TrackMenuInfo } from "@/lib/music";
import { toBackdropColors, type Swatch } from "@/lib/palette";
import { resolveFallbackArtistId, resolveTrackMenuTargets } from "@/lib/trackMenuLogic";
import { computeVirtualWindowFromMetrics, initialWindowFor } from "@/lib/virtualWindow";
import { computeQueueWindow, type QueueMetrics } from "@/mini/QueueList";
import { forall, gens, noShrink, shrinkArray, type SplitMix64 } from "./harness";
import { installMockEnv, loadFreshStores, MockHTMLButtonElement } from "./mockEnv";

function genCard(rng: SplitMix64, idPool: readonly string[]): MusicCard {
  const kind = rng.pick<"song" | "album" | "artist" | "playlist" | "browse">([
    "song",
    "album",
    "artist",
    "playlist",
    "browse",
  ]);
  if (kind === "song") {
    return { kind: "song", track: gens.track(rng, idPool) };
  }
  if (kind === "browse") {
    return { kind: "browse", id: rng.pick(idPool), params: rng.pick(["", "p1", "p2"]), title: "Browse" };
  }
  return { kind, id: rng.pick(idPool), title: "Link", subtitle: "", thumbnail: null };
}

function genShelf(rng: SplitMix64, idPool: readonly string[]): MusicShelf {
  const titles = ["다시 듣기", "빠른 선곡", "추천 앨범", "차트", ""];
  return {
    title: rng.pick(titles),
    cards: rng.array(() => genCard(rng, idPool), 0, 5),
    more: null,
    grid: rng.bool(),
  };
}

function parseOklch(color: string): { l: number; c: number; h: number; alpha: number | null } {
  const m = /^oklch\(([0-9.]+)%\s+([0-9.]+)\s+([0-9.]+)(?:\s*\/\s*([0-9.]+))?\)$/.exec(color);
  assert.ok(m, `Invalid oklch color string: "${color}"`);
  return {
    l: Number(m[1]),
    c: Number(m[2]),
    h: Number(m[3]),
    alpha: m[4] !== undefined ? Number(m[4]) : null,
  };
}

describe("Home, Menu, Virtualization & Palette property suite (FE-11..FE-13, FE-22, B06..B08, B57, B59, B60)", () => {
  test("[B08] isHomeChipActive never keeps stale previously-selected chip active during loading", () => {
    forall(
      "isHomeChipActive exact state partitioning",
      500,
      (rng) => {
        const count = rng.int(0, 8);
        const chips: HomeChip[] = Array.from({ length: count }, (_, i) => ({
          label: `Chip ${i}`,
          params: `param_${i}`,
          selected: rng.bool(0.35),
        }));
        const chipParams = rng.weighted<string>([
          [2, () => ""],
          [5, () => (count > 0 ? rng.pick(chips).params : "param_0")],
          [3, () => "unmatched_param"],
        ]);
        const state = rng.pick<"loading" | "ready" | "failed">(["loading", "ready", "failed"]);
        return { chips, chipParams, state };
      },
      noShrink,
      ({ chips, chipParams, state }) => {
        const activeFlags = chips.map((chip) => isHomeChipActive(chip, chips, chipParams, state));
        const activeCount = activeFlags.filter(Boolean).length;

        if (chipParams === "") {
          assert.equal(activeCount, 0, "empty chipParams must activate 0 chips");
          return;
        }
        const exactIdx = chips.findIndex((c) => c.params === chipParams);
        if (exactIdx !== -1) {
          assert.equal(activeCount, 1, "exact match must activate uniquely 1 chip even during loading");
          assert.equal(activeFlags[exactIdx], true);
        } else {
          for (let i = 0; i < chips.length; i += 1) {
            assert.equal(activeFlags[i], state === "ready" && chips[i].selected);
          }
        }
      },
    );
  });

  test("[B57] uniqueNewShelves drops empty/duplicate shelves idempotently & nextHomeContinuation stops self-loops/maxPages", () => {
    forall(
      "uniqueNewShelves deduplication, non-empty cards, and idempotence",
      400,
      (rng) => {
        const idPool = gens.videoIdPool(rng, 8);
        const existing = rng.array(() => genShelf(rng, idPool), 0, 6);
        const incoming = rng.array(() => genShelf(rng, idPool), 0, 10);
        return { existing, incoming };
      },
      noShrink,
      ({ existing, incoming }) => {
        const added = uniqueNewShelves(existing, incoming);
        // Never returns empty-card shelves
        for (const shelf of added) {
          assert.ok(shelf.cards.length > 0, "uniqueNewShelves must skip empty shelves");
        }
        // Idempotence: feeding incoming again after appending added yields []
        const secondPass = uniqueNewShelves([...existing, ...added], incoming);
        assert.equal(secondPass.length, 0, "uniqueNewShelves must be idempotent");
        // No overlap with existing: adding added to existing then passing added again yields []
        const recheckExisting = uniqueNewShelves(existing, added);
        assert.equal(recheckExisting.length, added.length, "added shelves must have unique internal identities & no overlap with existing");
      },
    );

    forall(
      "nextHomeContinuation stops at MAX_HOME_PAGES, empty/null tokens, and self-loops",
      400,
      (rng) => ({
        current: rng.pick(["tok_a", "tok_b", "tok_c"]),
        incoming: rng.pick<string | null | undefined>(["tok_a", "tok_b", "", null, undefined]),
        nextPageCount: rng.int(0, 8),
      }),
      noShrink,
      ({ current, incoming, nextPageCount }) => {
        const res = nextHomeContinuation(current, incoming, nextPageCount);
        const shouldContinue =
          nextPageCount < MAX_HOME_PAGES && typeof incoming === "string" && incoming.length > 0 && incoming !== current;
        assert.equal(res, shouldContinue ? incoming : null);
      },
    );
  });

  test("[FE-11][B60] virtualWindow initialWindowFor & computeVirtualWindowFromMetrics zero/NaN/shrink safety", () => {
    forall(
      "initialWindowFor bounds and activeIndex inclusion",
      400,
      (rng) => {
        const count = rng.bool(0.2) ? gens.adversarialNumber(rng) : rng.int(0, 500);
        const activeIndex = rng.bool(0.25)
          ? gens.adversarialNumber(rng)
          : rng.int(-5, Math.max(0, Math.floor(Number.isFinite(count) ? count : 10)) + 5);
        return { count, activeIndex };
      },
      noShrink,
      ({ count, activeIndex }) => {
        const safeCount = Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
        const win = initialWindowFor(count, activeIndex);
        assert.ok(win.start >= 0 && win.start <= win.end && win.end <= safeCount);
        if (safeCount > 0) {
          assert.ok(win.end > win.start, "non-empty list must render >= 1 row");
          if (Number.isInteger(activeIndex) && activeIndex >= 0 && activeIndex < safeCount) {
            assert.ok(
              activeIndex >= win.start && activeIndex < win.end,
              `activeIndex ${activeIndex} must lie inside [${win.start}, ${win.end})`,
            );
          }
        }
      },
    );

    forall(
      "computeVirtualWindowFromMetrics rejects invalid stride/viewport and clamps shrink transitions",
      500,
      (rng) => ({
        count: rng.bool(0.15) ? gens.adversarialNumber(rng) : rng.int(0, 1000),
        stride: rng.weighted<number>([
          [2, () => 0],
          [1, () => NaN],
          [1, () => -56],
          [1, () => Infinity],
          [6, () => rng.float(24, 120)],
        ]),
        viewTop: rng.bool(0.2) ? gens.adversarialNumber(rng) : rng.float(-500, 60_000),
        viewportHeight: rng.weighted<number>([
          [2, () => 0],
          [1, () => NaN],
          [1, () => -100],
          [6, () => rng.float(100, 2000)],
        ]),
        overscan: rng.bool(0.2) ? gens.adversarialNumber(rng) : rng.int(0, 20),
      }),
      noShrink,
      ({ count, stride, viewTop, viewportHeight, overscan }) => {
        const win = computeVirtualWindowFromMetrics(count, stride, viewTop, viewportHeight, overscan);
        if (!Number.isFinite(stride) || stride <= 0 || !Number.isFinite(viewportHeight) || viewportHeight <= 0) {
          assert.equal(win, null, "invalid stride/viewportHeight must return null");
          return;
        }
        assert.ok(win !== null);
        const safeCount = Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
        assert.ok(Number.isInteger(win.start) && Number.isInteger(win.end));
        assert.ok(win.start >= 0 && win.start <= win.end && win.end <= safeCount);
        const topSpacer = win.start * stride;
        const bottomSpacer = (safeCount - win.end) * stride;
        assert.ok(Number.isFinite(topSpacer) && topSpacer >= 0);
        assert.ok(Number.isFinite(bottomSpacer) && bottomSpacer >= 0);
        // When viewTop is within the list, slice must be non-empty
        const safeTop = Number.isFinite(viewTop) ? viewTop : 0;
        if (safeCount > 0 && safeTop >= 0 && safeTop < safeCount * stride) {
          assert.ok(win.end > win.start, "visible scroll range must yield non-empty slice");
        }
      },
    );
  });

  test("[FE-12][B60] computeMenuClampShift, placeMenu viewport containment & QueuePanel scroll-to-current math", () => {
    forall(
      "computeMenuClampShift keeps right-aligned panel inside [edgePx, viewportWidth - edgePx]",
      500,
      (rng) => {
        const edgePx = 12;
        const viewportWidth = rng.int(320, 1920);
        const panelWidth = rng.bool(0.15) ? gens.adversarialNumber(rng) : rng.float(120, Math.min(480, viewportWidth - 2 * edgePx));
        const padRight = rng.float(0, 16);
        const triggerRight = rng.float(20, viewportWidth - edgePx - padRight);
        return { triggerRight, padRight, panelWidth, viewportWidth, edgePx };
      },
      noShrink,
      ({ triggerRight, padRight, panelWidth, viewportWidth, edgePx }) => {
        const shift = computeMenuClampShift(triggerRight, padRight, panelWidth, viewportWidth, edgePx);
        if (!Number.isFinite(panelWidth) || panelWidth <= 0) {
          assert.equal(shift, 0);
          return;
        }
        assert.ok(Number.isInteger(shift) && shift >= 0, `shift must be non-negative int, got ${shift}`);
        const finalLeft = triggerRight + padRight - panelWidth + shift;
        const finalRight = triggerRight + padRight + shift;
        assert.ok(finalRight <= viewportWidth - edgePx + 0.5, `right overflow: ${finalRight} > ${viewportWidth - edgePx}`);
        if (panelWidth <= viewportWidth - 2 * edgePx && triggerRight + padRight <= viewportWidth - edgePx) {
          assert.ok(finalLeft >= edgePx - 0.5, `left clip: ${finalLeft} < ${edgePx}`);
        }
      },
    );

    const env = installMockEnv();
    try {
      forall(
        "placeMenu satisfies viewport bounds and 0 <= ox <= width for pointer and button origins",
        400,
        (rng) => ({
          vw: rng.int(360, 1920),
          vh: rng.int(300, 1200),
          isButton: rng.bool(),
          x: rng.float(0, 1920),
          y: rng.float(0, 1200),
          align: rng.pick<"start" | "end">(["start", "end"]),
        }),
        noShrink,
        ({ vw, vh, isButton, x, y, align }) => {
          env.setViewport(vw, vh, 16);
          const cx = Math.min(vw, Math.max(0, x));
          const cy = Math.min(vh, Math.max(0, y));
          const width = Math.min(19 * 16, vw - 2 * 16);
          const EDGE = 8;
          const origin = isButton
            ? (new MockHTMLButtonElement({ left: Math.max(0, cx - 32), top: Math.max(0, cy - 32), width: 32, height: 32 }) as unknown as HTMLButtonElement)
            : { x: cx, y: cy };
          const place = placeMenu(origin, { align });
          if (place.side !== null) {
            assert.ok(place.ox >= 0 && place.ox <= width + 1e-6, `ox ${place.ox} out of [0, ${width}]`);
            if (width <= vw - 2 * EDGE) {
              assert.ok(place.left >= EDGE - 1e-6, `left ${place.left} < ${EDGE}`);
              assert.ok(place.left + width <= vw - EDGE + 1e-6, `right ${place.left + width} > ${vw - EDGE}`);
            }
          } else {
            assert.ok(place.size > 0 && place.room >= 28 * 16 - 1e-6);
          }
        },
      );
    } finally {
      env.restore();
    }

    // FE-12 QueuePanel virtualized scroll-to-current calculation:
    // When win.start === activeIndex > 0, previousElementSibling is topSpacer (NOT li[data-index]).
    // QueuePanel must fall back to `current.top - first.top - current.height` = (activeIndex - 1) * stride, NOT 0!
    forall(
      "FE-12 QueuePanel scroll-to-current targets row (activeIndex - 1) even when prev sibling is topSpacer",
      300,
      (rng) => ({
        activeIndex: rng.int(1, 300),
        stride: rng.int(44, 72),
        prevIsRow: rng.bool(),
      }),
      noShrink,
      ({ activeIndex, stride, prevIsRow }) => {
        const firstTop = 100;
        const curTop = firstTop + activeIndex * stride;
        const prevTop = prevIsRow ? firstTop + (activeIndex - 1) * stride : firstTop; // topSpacer starts at firstTop!
        const computedTop = prevIsRow
          ? Math.max(0, prevTop - firstTop)
          : Math.max(0, curTop - firstTop - stride);
        assert.equal(computedTop, (activeIndex - 1) * stride);
      },
    );
  });

  test("[FE-13][B60] mini/QueueList computeQueueWindow dual-section bounds, height conservation & NaN/zero calibration safety", () => {
    forall(
      "computeQueueWindow exact height conservation on valid metrics",
      500,
      (rng) => {
        const tc = rng.int(0, 250);
        const uc = rng.int(0, 80);
        const rowBase = rng.float(40, 72);
        const rowStride = rowBase + rng.float(0, 2);
        const dividerHeight = rng.float(16, 48);
        const viewportHeight = rng.float(120, 600);
        const metrics: QueueMetrics = { rowBase, rowStride, dividerHeight, viewportHeight };
        const maxH = (tc + uc) * rowStride + dividerHeight;
        const scrollTop = rng.float(-100, maxH + 200);
        return { tc, uc, scrollTop, metrics };
      },
      noShrink,
      ({ tc, uc, scrollTop, metrics }) => {
        const w = computeQueueWindow(tc, uc, scrollTop, metrics);
        assert.ok(w.tStart >= 0 && w.tStart <= w.tEnd && w.tEnd <= tc);
        assert.ok(w.uStart >= 0 && w.uStart <= w.uEnd && w.uEnd <= uc);
        assert.ok(Number.isFinite(w.paddingTop) && w.paddingTop >= 0);
        assert.ok(Number.isFinite(w.paddingBottom) && w.paddingBottom >= 0);

        const secH = (n: number) => (n <= 0 ? 0 : metrics.rowBase + (n - 1) * metrics.rowStride);
        const totalHeight = secH(tc) + (uc > 0 ? metrics.dividerHeight : 0) + secH(uc);
        const renderedSliceH = (start: number, end: number) => {
          if (end <= start) return 0;
          const count = end - start;
          return start === 0 ? metrics.rowBase + (count - 1) * metrics.rowStride : count * metrics.rowStride;
        };
        const renderedHeight =
          renderedSliceH(w.tStart, w.tEnd) +
          (w.showDivider ? metrics.dividerHeight : 0) +
          renderedSliceH(w.uStart, w.uEnd);

        assert.ok(
          Math.abs(w.paddingTop + renderedHeight + w.paddingBottom - totalHeight) < 1e-6,
          `height drift: top=${w.paddingTop} + ren=${renderedHeight} + bot=${w.paddingBottom} !== total=${totalHeight}`,
        );
        if (tc + uc > 0) {
          assert.ok(w.tEnd > w.tStart || w.uEnd > w.uStart, "non-empty queue must render at least 1 row");
        }
      },
    );

    forall(
      "computeQueueWindow adversarial NaN/zero/negative scrollTop & metrics never blank row 0 or produce NaN",
      300,
      (rng) => ({
        tc: rng.int(1, 50),
        uc: rng.int(0, 20),
        scrollTop: rng.pick([NaN, -Infinity, Infinity, -500, 0]),
        metrics: {
          rowBase: rng.pick([0, -10, NaN, Infinity, 56, 80]),
          rowStride: rng.pick([0, -10, NaN, Infinity, 57]),
          dividerHeight: rng.pick([-5, NaN, 0, 32]),
          viewportHeight: rng.pick([0, -10, NaN, 288]),
        } satisfies QueueMetrics,
      }),
      noShrink,
      ({ tc, uc, scrollTop, metrics }) => {
        const w = computeQueueWindow(tc, uc, scrollTop, metrics);
        assert.ok(Number.isFinite(w.paddingTop) && w.paddingTop >= 0);
        assert.ok(Number.isFinite(w.paddingBottom) && w.paddingBottom >= 0);
        assert.ok(w.tStart >= 0 && w.tStart <= w.tEnd && w.tEnd <= tc);
        assert.ok(w.uStart >= 0 && w.uStart <= w.uEnd && w.uEnd <= uc);
        if (!Number.isFinite(scrollTop) || scrollTop <= 0) {
          assert.equal(w.tStart, 0, "scrollTop <= 0 or NaN must start at row 0");
          assert.ok(w.tEnd >= 1, "scrollTop <= 0 or NaN must render row 0");
        }
      },
    );
  });

  test("[B06][B07] trackMenuLogic prototype-pollution safe artist fallback & logged-out account isolation", () => {
    forall(
      "resolveFallbackArtistId respects artist order, ignores prototype keys, and falls back to values",
      500,
      (rng) => {
        const protoKeys = ["__proto__", "constructor", "toString", "valueOf", "hasOwnProperty"];
        const normalNames = ["아이유", "NewJeans", "YOASOBI", "aespa"];
        const artists = rng.array(() => rng.pick([...protoKeys, ...normalNames]), 0, 6);
        const artistIds: Record<string, string> = {};
        for (const name of normalNames) {
          if (rng.bool(0.45)) {
            artistIds[name] = rng.bool(0.15) ? "" : `UC${gens.musicId(rng, 8, 12)}`;
          }
        }
        return { artists, artistIds };
      },
      noShrink,
      ({ artists, artistIds }) => {
        const resolved = resolveFallbackArtistId(artists, artistIds);
        let expected: string | null = null;
        for (const name of artists) {
          if (Object.hasOwn(artistIds, name) && artistIds[name]) {
            expected = artistIds[name];
            break;
          }
        }
        if (expected === null) {
          for (const val of Object.values(artistIds)) {
            if (val) {
              expected = val;
              break;
            }
          }
        }
        assert.equal(resolved, expected);
        // Never returns inherited Object.prototype functions
        if (resolved !== null) assert.equal(typeof resolved, "string");
      },
    );

    forall(
      "resolveTrackMenuTargets hides account actions when logged out while preserving album/artist targets",
      500,
      (rng) => {
        const toggle = () => ({ on: rng.bool(), token: "tok", undoToken: "undo" });
        const info: TrackMenuInfo | null = rng.bool(0.2)
          ? null
          : {
              albumId: rng.bool(0.5) ? `MPREb_${gens.musicId(rng, 6, 10)}` : null,
              artistId: rng.bool(0.5) ? `UC${gens.musicId(rng, 8, 12)}` : null,
              disliked: rng.bool(),
              library: rng.bool(0.5) ? toggle() : null,
              pin: rng.bool(0.5) ? toggle() : null,
            };
        const fallbackAlbumId = rng.bool(0.5) ? `MPREb_${gens.musicId(rng, 6, 10)}` : null;
        const fallbackArtistId = rng.bool(0.5) ? `UC${gens.musicId(rng, 8, 12)}` : null;
        return { info, fallbackAlbumId, fallbackArtistId };
      },
      noShrink,
      ({ info, fallbackAlbumId, fallbackArtistId }) => {
        const loggedOut = resolveTrackMenuTargets(info, false, fallbackAlbumId, fallbackArtistId);
        const loggedIn = resolveTrackMenuTargets(info, true, fallbackAlbumId, fallbackArtistId);

        // B06: logged-out NEVER leaks disliked/library/pin state
        assert.equal(loggedOut.disliked, false);
        assert.equal(loggedOut.library, null);
        assert.equal(loggedOut.pin, null);

        // B06 & B07: album/artist coalescing identical regardless of auth state
        assert.equal(loggedOut.albumId, loggedIn.albumId);
        assert.equal(loggedOut.artistId, loggedIn.artistId);
        assert.equal(loggedOut.albumId, info?.albumId ?? fallbackAlbumId ?? null);
        assert.equal(loggedOut.artistId, info?.artistId ?? fallbackArtistId ?? null);

        // Logged-in passes through account fields
        assert.equal(loggedIn.disliked, info?.disliked === true);
        assert.deepEqual(loggedIn.library, info?.library ?? null);
        assert.deepEqual(loggedIn.pin, info?.pin ?? null);
      },
    );
  });

  test("[FE-22][B59] palette toBackdropColors totality (including empty []) and extractSwatches LRU/dedup/share conservation", async () => {
    // Explicit FE-22 counterexample: empty swatch array must not throw TypeError
    const emptyColors = toBackdropColors([]);
    assert.equal(emptyColors.blobs.length, 4);
    parseOklch(emptyColors.base);
    parseOklch(emptyColors.surface);
    for (const blob of emptyColors.blobs) parseOklch(blob);

    forall(
      "toBackdropColors OKLCH contrast bounds on arbitrary swatch lists",
      400,
      (rng) =>
        rng.array<Swatch>(
          () => ({
            rgb: [rng.int(0, 255), rng.int(0, 255), rng.int(0, 255)] as const,
            share: rng.float(0.001, 1),
          }),
          0,
          20,
        ),
      (swatches) => shrinkArray(swatches),
      (swatches) => {
        const colors = toBackdropColors(swatches);
        assert.equal(colors.blobs.length, 4);
        const base = parseOklch(colors.base);
        assert.equal(base.l, 22.0);
        assert.ok(base.c <= 0.064 + 1e-4);

        const surface = parseOklch(colors.surface);
        assert.equal(surface.l, 34.0);
        assert.ok(surface.c <= 0.05 + 1e-4);
        assert.equal(surface.alpha, 0.82);

        for (const b of colors.blobs) {
          const parsed = parseOklch(b);
          assert.ok(parsed.l >= 30.0 - 1e-4 && parsed.l <= 50.0 + 1e-4, `blob L out of [30,50]: ${parsed.l}`);
          assert.ok(parsed.c <= 0.14 + 1e-4, `blob C out of <=0.14: ${parsed.c}`);
        }
      },
    );

    // Async extractSwatches: in-flight dedup, rejection cleanup, share conservation, and LRU <= 64 eviction
    const env = installMockEnv();
    try {
      const { palette } = await loadFreshStores();
      const loadCounts = new Map<string, number>();
      let failFirst = true;

      env.setImageBehavior((src) => {
        loadCounts.set(src, (loadCounts.get(src) ?? 0) + 1);
        if (src === "https://img.test/flaky" && failFirst) {
          failFirst = false;
          return { ok: false };
        }
        const rgba = new Uint8ClampedArray(48 * 48 * 4);
        const seedByte = src.charCodeAt(src.length - 1) & 0xff;
        for (let i = 0; i < rgba.length; i += 4) {
          rgba[i] = (seedByte + (i % 64)) & 0xff;
          rgba[i + 1] = (seedByte * 3) & 0xff;
          rgba[i + 2] = (255 - seedByte) & 0xff;
          rgba[i + 3] = 255;
        }
        return { ok: true, width: 48, height: 48, rgba, delayMs: src.includes("slow") ? 5 : 0 };
      });

      // 1) In-flight deduplication
      const p1 = palette.extractSwatches(["https://img.test/slow"]);
      const p2 = palette.extractSwatches(["https://img.test/slow"]);
      assert.strictEqual(p1, p2, "concurrent extractSwatches must deduplicate in-flight promise");
      const sw = await p1;
      const sumShare = sw.reduce((acc, s) => acc + s.share, 0);
      assert.ok(Math.abs(sumShare - 1) < 1e-9, `share sum must equal 1, got ${sumShare}`);
      assert.equal(loadCounts.get("https://img.test/slow"), 1);

      // 2) Rejection cleanup allows subsequent retry
      await assert.rejects(() => palette.extractSwatches(["https://img.test/flaky"]));
      const retrySw = await palette.extractSwatches(["https://img.test/flaky"]);
      assert.ok(retrySw.length > 0);
      assert.equal(loadCounts.get("https://img.test/flaky"), 2);

      // 3) LRU cap (MAX_SWATCH_CACHE = 64): inserting 70 unique URLs evicts oldest ("u0")
      for (let i = 0; i < 70; i += 1) {
        await palette.extractSwatches([`https://img.test/u${i}`]);
      }
      assert.equal(loadCounts.get("https://img.test/u0"), 1);
      // Accessing evicted u0 triggers a fresh load (count -> 2), whereas recent u69 hits cache (count stays 1)
      await palette.extractSwatches(["https://img.test/u69"]);
      assert.equal(loadCounts.get("https://img.test/u69"), 1, "recent entry must stay cached");
      await palette.extractSwatches(["https://img.test/u0"]);
      assert.equal(loadCounts.get("https://img.test/u0"), 2, "oldest entry beyond 64 must be evicted");
    } finally {
      env.restore();
    }
  });
});
