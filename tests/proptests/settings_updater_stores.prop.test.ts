import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { describe, test } from "node:test";
import {
  buildEqSplinePaths,
  clampEqDb,
  EQ_BAND_XS,
  EQ_PLOT_BOTTOM,
  EQ_PLOT_TOP,
  eqGainToY,
  eqNearestBand,
  eqYToGain,
} from "@/components/topbar/eqGraph";
import { isAccountSessionChange } from "@/lib/api";
import type { AccountStatus, AirPlayDeviceKind, AirPlayState, UpdateCheckResult, UpdateProgress } from "@/lib/bridge";
import {
  clampSeekTarget,
  clampVolume,
  END_GUARD_MS,
  MIN_RESTORE_MS,
  readInterpolatedMs,
  resolveInitialRestore,
  resolveRestoredDurationMs,
  SEEK_SETTLE_MS,
  SEEK_TOLERANCE_MS,
  settleIncomingPosition,
} from "@/lib/playerStores";
import type { PlayerStatus } from "@/lib/player";
import {
  AIRPLAY_LATENCY_OPTIONS,
  DEFAULT_EQ_BANDS,
  EQ_PRESETS,
  matchEqPreset,
  parseEqBands,
  type AudioQuality,
  type LyricSize,
  type CrossfadeSeconds,
  type EqBands,
} from "@/lib/settings";
import {
  formatBytesMb,
  formatPublishedDate,
  formatReleaseNotes,
  getTransferDisplay,
  type UpdaterStatus,
} from "@/lib/updater";
import { forall, forallAsync, gens, noShrink, shrinkArray, shrinkString } from "./harness";
import { flushMicrotasks, installMockEnv, loadFreshStores, mountExternalStore } from "./mockEnv";

describe("Settings, PlayerStores, Library, Updater, AirPlay & Version Manifests suite (FE-14..FE-16, FE-19..FE-21, A4, A7, B01, B58..B61)", () => {
  test("[FE-21][B59] parseEqBands clamping/0.5-rounding/no--0, matchEqPreset, and stateful settings reload round-trip", async () => {
    forall(
      "parseEqBands always returns 5 finite 0.5-step values in [-12,12] with zero -0",
      500,
      (rng) =>
        rng.weighted<unknown>([
          [4, () => Array.from({ length: 5 }, () => rng.float(-50, 50))],
          [2, () => Array.from({ length: 5 }, () => gens.adversarialNumber(rng))],
          [1, () => [-0.2, -0, 0.24, 12.9, -12.9]],
          [1, () => [1, 2, 3]],
          [1, () => [1, 2, 3, 4, 5, 6]],
          [1, () => rng.pick([null, undefined, "1,2,3,4,5", {}, 42, ["0", 0, 0, 0, 0]])],
        ]),
      noShrink,
      (raw) => {
        const bands = parseEqBands(raw);
        assert.equal(bands.length, 5);
        for (const v of bands) {
          assert.ok(Number.isFinite(v), `band must be finite: ${v}`);
          assert.ok(v >= -12 && v <= 12, `band out of [-12,12]: ${v}`);
          assert.equal(Math.round(v * 2), v * 2, `band must be quantized to 0.5 step: ${v}`);
          assert.equal(Object.is(v, -0), false, "band must never be -0");
        }
        // Idempotence: parseEqBands(parseEqBands(x)) deep-equals parseEqBands(x)
        assert.deepEqual(parseEqBands(bands), bands);
      },
    );

    // Every built-in preset round-trips through matchEqPreset
    for (const preset of EQ_PRESETS) {
      assert.equal(matchEqPreset(preset.bands)?.id, preset.id);
    }

    // Stateful runtime setter + localStorage reload round-trip (FE-21 counterexample)
    await forallAsync(
      "settings runtime setters normalize & survive reload (rejecting invalid enums and NaN EQ)",
      50,
      (rng) => ({
        rawBands: [
          rng.bool(0.3) ? gens.adversarialNumber(rng) : rng.float(-30, 30),
          rng.float(-30, 30),
          rng.bool(0.3) ? NaN : rng.float(-15, 15),
          rng.float(-15, 15),
          -0.2,
        ] as unknown as EqBands,
        quality: rng.pick<AudioQuality>(["high", "normal", "low"]),
        lyricSize: rng.pick<LyricSize>([24, 28, 34]),
        crossfade: rng.pick<CrossfadeSeconds>([0, 2, 4, 6, 8, 10, 12]),
        latency: rng.pick(AIRPLAY_LATENCY_OPTIONS),
        normalize: rng.bool(),
      }),
      noShrink,
      async ({ rawBands, quality, lyricSize, crossfade, latency, normalize }) => {
        const env = installMockEnv();
        try {
          const s1 = await loadFreshStores();
          s1.settings.setAudioQuality(quality);
          s1.settings.setLyricSize(lyricSize);
          s1.settings.setCrossfadeSeconds(crossfade);
          s1.settings.setAirPlayLatencyMs(latency);
          s1.settings.setNormalize(normalize);
          s1.settings.setEqBands(rawBands);

          // Invalid runtime enums must be ignored
          s1.settings.setAudioQuality("ultra" as AudioQuality);
          s1.settings.setLyricSize(99 as LyricSize);
          s1.settings.setCrossfadeSeconds(99 as CrossfadeSeconds);
          s1.settings.setAirPlayLatencyMs(777 as (typeof AIRPLAY_LATENCY_OPTIONS)[number]);

          const expectedBands = parseEqBands(rawBands);
          assert.deepEqual(s1.settings.getEqBands(), expectedBands);
          for (const b of s1.settings.getEqBands()) {
            assert.equal(Object.is(b, -0), false);
          }

          // Flush debounced EQ save via pagehide event and reload fresh store
          env.dispatchWindowEvent("pagehide");
          const s2 = await loadFreshStores();
          assert.deepEqual(s2.settings.getEqBands(), expectedBands, "EQ bands must survive reload without null-reset");
          assert.equal(s2.settings.getAudioQuality(), quality);
          assert.equal(s2.settings.getLyricSize(), lyricSize);
          assert.equal(s2.settings.getCrossfadeSeconds(), crossfade);
          assert.equal(s2.settings.getAirPlayLatencyMs(), latency);
          assert.equal(s2.settings.getNormalize(), normalize);
        } finally {
          env.restore();
        }
      },
    );

    // Corrupt localStorage payloads always parse safely to valid defaults
    const env = installMockEnv();
    try {
      const payloads = [
        "{not json",
        JSON.stringify({ lyricSize: 999 }),
        "null",
        "[]",
        JSON.stringify({ audioQuality: "lossless", crossfadeSeconds: 3, airplayLatencyMs: 13, eqBands: [NaN], upNext: "yes" }),
        JSON.stringify({ eqBands: [-0.2, 99, -99, 1.24, 0], sidePanels: { nav: "no", queue: false, extra: true } }),
      ];
      for (const raw of payloads) {
        env.localStorage.setItem("lyrics-player:settings", raw);
        const { settings } = await loadFreshStores();
        assert.ok(["high", "normal", "low"].includes(settings.getAudioQuality()));
        assert.equal(settings.getLyricSize(), 28);
        assert.ok([0, 2, 4, 6, 8, 10, 12].includes(settings.getCrossfadeSeconds()));
        assert.ok(AIRPLAY_LATENCY_OPTIONS.includes(settings.getAirPlayLatencyMs()));
        const bands = settings.getEqBands();
        assert.equal(bands.length, 5);
        for (const v of bands) {
          assert.ok(Number.isFinite(v) && v >= -12 && v <= 12 && !Object.is(v, -0));
        }
      }
      assert.deepEqual(parseEqBands([NaN, 0, 0, 0, 0]), DEFAULT_EQ_BANDS);
    } finally {
      env.restore();
    }
  });

  test("[FE-14][FE-15][FE-16] playerStores clampSeekTarget, clampVolume, readInterpolatedMs, settleIncomingPosition & sound/position persistence", async () => {
    forall(
      "clampSeekTarget & clampVolume reject NaN/Infinity and clamp finite values",
      500,
      (rng) => ({
        ms: gens.adversarialNumber(rng),
        dur: rng.bool(0.25) ? gens.adversarialNumber(rng) : rng.float(0, 600_000),
        vol: gens.adversarialNumber(rng),
      }),
      noShrink,
      ({ ms, dur, vol }) => {
        const seek = clampSeekTarget(ms, dur);
        if (!Number.isFinite(ms)) {
          assert.equal(seek, null);
        } else {
          assert.ok(seek !== null && Number.isFinite(seek) && seek >= 0);
          if (Number.isFinite(dur) && dur > 0) {
            assert.ok(seek <= dur);
          }
        }

        const v = clampVolume(vol);
        if (!Number.isFinite(vol)) {
          assert.equal(v, null);
        } else {
          assert.ok(v !== null && Number.isInteger(v) && v >= 0 && v <= 100, `volume ${v} must be int 0..100`);
        }
      },
    );

    forall(
      "readInterpolatedMs stays finite in [0, durationMs] across adversarial anchors (FE-14/FE-15)",
      500,
      (rng) => ({
        status: rng.pick<PlayerStatus>(["idle", "loading", "playing", "buffering", "paused", "ended", "error"]),
        dur: rng.bool(0.2) ? gens.adversarialNumber(rng) : rng.float(0, 400_000),
        posMs: rng.bool(0.25) ? gens.adversarialNumber(rng) : rng.float(-1000, 500_000),
        perfMs: rng.bool(0.15) ? gens.adversarialNumber(rng) : rng.float(0, 100_000),
        delta: rng.float(-5000, 60_000),
      }),
      noShrink,
      ({ status, dur, posMs, perfMs, delta }) => {
        const nowPerf = Number.isFinite(perfMs) ? perfMs + delta : 1000;
        const ms = readInterpolatedMs(status, dur, { posMs, perfMs }, nowPerf);
        assert.ok(Number.isFinite(ms) && ms >= 0, `readInterpolatedMs must be finite >= 0, got ${ms}`);
        if (Number.isFinite(dur) && dur > 0) {
          assert.ok(ms <= dur, `readInterpolatedMs ${ms} > durationMs ${dur}`);
        }
        // Monotonicity when playing with finite anchor
        if (status === "playing" && Number.isFinite(perfMs) && Number.isFinite(posMs) && posMs >= 0) {
          const later = readInterpolatedMs(status, dur, { posMs, perfMs }, nowPerf + 500);
          assert.ok(later >= ms, "playing clock must be monotone non-decreasing");
        }
      },
    );

    forall(
      "settleIncomingPosition holds seek target against stale heartbeats until tolerance or timeout (FE-14)",
      400,
      (rng) => {
        const target = rng.int(10_000, 200_000);
        const startPerf = rng.int(1000, 50_000);
        const until = startPerf + SEEK_SETTLE_MS;
        const nowPerf = rng.int(startPerf, until + 1000);
        const incoming = rng.bool(0.15) ? gens.adversarialNumber(rng) : rng.int(0, 220_000);
        return { target, until, nowPerf, incoming };
      },
      noShrink,
      ({ target, until, nowPerf, incoming }) => {
        const pending = { ms: target, until };
        const res = settleIncomingPosition(incoming, pending, nowPerf);
        const safeIncoming = Number.isFinite(incoming) ? Math.max(0, incoming) : 0;
        const expired = nowPerf > until;
        const withinTolerance = Math.abs(safeIncoming - target) < SEEK_TOLERANCE_MS;
        if (expired || withinTolerance) {
          assert.equal(res.held, false);
          assert.equal(res.nextPending, null);
          assert.equal(res.posMs, safeIncoming);
        } else {
          assert.equal(res.held, true);
          assert.strictEqual(res.nextPending, pending);
          assert.equal(res.posMs, target, "stale heartbeat must not pull position backward");
        }
      },
    );

    forall(
      "resolveInitialRestore preserves fallback duration when starting at 0:00 (saved=null or <MIN_RESTORE_MS) and restores >=MIN_RESTORE_MS positions safely",
      300,
      (rng) => {
        const videoId = "dQw4w9WgXcQ";
        const savedKind = rng.int(0, 3);
        const saved =
          savedKind === 0
            ? null
            : {
                videoId: savedKind === 1 ? "otherVideo1" : videoId,
                positionMs: savedKind === 2 ? rng.int(0, MIN_RESTORE_MS - 1) : rng.int(MIN_RESTORE_MS, 300_000),
                durationMs: rng.bool(0.35) ? 0 : rng.int(1, 400_000),
              };
        const fallbackDur = rng.bool(0.2) ? gens.adversarialNumber(rng) : rng.int(0, 400_000);
        return { videoId, saved, fallbackDur };
      },
      noShrink,
      ({ videoId, saved, fallbackDur }) => {
        const res = resolveInitialRestore(saved, videoId, fallbackDur);
        assert.ok(Number.isFinite(res.startMs) && res.startMs >= 0);
        assert.ok(Number.isFinite(res.durationMs) && res.durationMs >= 0);

        const safeFallback = Number.isFinite(fallbackDur) && fallbackDur > 0 ? fallbackDur : 0;
        const matched = saved && saved.videoId === videoId ? saved : null;
        const safeSavedDur = matched && Number.isFinite(matched.durationMs) && matched.durationMs > 0 ? matched.durationMs : 0;

        if (!matched || matched.positionMs < MIN_RESTORE_MS) {
          assert.equal(res.startMs, 0);
          assert.equal(res.durationMs, safeSavedDur > 0 ? safeSavedDur : safeFallback);
        } else {
          assert.equal(res.startMs, matched.positionMs);
          const expectedDur =
            safeSavedDur > matched.positionMs ? safeSavedDur : safeFallback > matched.positionMs ? safeFallback : 0;
          assert.equal(res.durationMs, expectedDur);
        }
      },
    );

    forall(
      "resolveRestoredDurationMs preserves restored duration across paused/loading/buffering and yields to authoritative duration",
      300,
      (rng) => ({
        incomingDur: rng.bool(0.65) ? 0 : rng.int(1, 500_000),
        status: rng.pick<PlayerStatus>(["idle", "loading", "playing", "buffering", "paused", "ended", "error"]),
        restoredDur: rng.bool(0.2) ? gens.adversarialNumber(rng) : rng.int(0, 500_000),
      }),
      noShrink,
      ({ incomingDur, status, restoredDur }) => {
        const out = resolveRestoredDurationMs(incomingDur, status, restoredDur);
        const holdStatus = status === "paused" || status === "loading" || status === "buffering";
        if (incomingDur === 0 && holdStatus && Number.isFinite(restoredDur) && restoredDur > 0) {
          assert.equal(out, restoredDur, `expected restored duration during ${status}`);
        } else {
          assert.equal(out, incomingDur);
        }
      },
    );

    // FE-16: clampVolume output ALWAYS round-trips cleanly through soundStore without resetting to 100!
    // Also verify savePlaybackPosition / positionStore guard thresholds.
    const env = installMockEnv();
    try {
      for (const rawVol of [0, 0.4, 50.5, 99.6, 150, -10]) {
        const clamped = clampVolume(rawVol)!;
        const s1 = await loadFreshStores();
        s1.playerStores.soundStore.write({ volume: clamped, muted: false });
        const s2 = await loadFreshStores();
        assert.equal(s2.playerStores.soundStore.read().volume, clamped, `soundStore must round-trip ${clamped}`);
      }

      const s = await loadFreshStores();
      const vid = "abcdefghijk";
      s.playerStores.savePlaybackPosition(vid, MIN_RESTORE_MS + 5000, 120_000);
      assert.deepEqual(s.playerStores.positionStore.read(), {
        videoId: vid,
        positionMs: MIN_RESTORE_MS + 5000,
        durationMs: 120_000,
      });
      // Near end (< END_GUARD_MS remaining) clears stored position
      s.playerStores.savePlaybackPosition(vid, 120_000 - END_GUARD_MS + 100, 120_000);
      assert.equal(s.playerStores.positionStore.read(), null);
      // NaN must not overwrite valid stored position
      s.playerStores.savePlaybackPosition(vid, 30_000, 120_000);
      s.playerStores.savePlaybackPosition(vid, NaN, 120_000);
      assert.equal(s.playerStores.positionStore.read()?.positionMs, 30_000);
    } finally {
      env.restore();
    }
  });

  test("[A7][B59] isAccountSessionChange reflexivity/session partitioning, inFlightReads preservation & stale accountStatus race", async () => {
    forall(
      "isAccountSessionChange is reflexive (same status is NEVER a session change) and partitions sessions cleanly",
      500,
      (rng) => {
        const makeStatus = (): AccountStatus => {
          const connected = rng.bool();
          if (!connected) return { connected: false };
          const status: AccountStatus = { connected: true };
          if (rng.bool(0.6)) status.email = rng.pick(["a@gmail.com", "b@gmail.com"]);
          if (rng.bool(0.6)) status.name = rng.pick(["Alice", "Bob"]);
          return status;
        };
        return { s1: makeStatus(), s2: makeStatus() };
      },
      noShrink,
      ({ s1, s2 }) => {
        // Reflexivity: identical status must NEVER trigger session reset/remount!
        assert.equal(
          isAccountSessionChange(s1, { ...s1 }),
          false,
          `isAccountSessionChange(s, s) must be false for ${JSON.stringify(s1)}`,
        );
        // Connected flip is always a session change
        if (s1.connected !== s2.connected) {
          assert.equal(isAccountSessionChange(s1, s2), true);
        }
        // Both disconnected is never a session change
        if (!s1.connected && !s2.connected) {
          assert.equal(isAccountSessionChange(s1, s2), false);
        }
        // Both connected with same non-null email is never a session change (even if display name changed)
        if (s1.connected && s2.connected && s1.email && s2.email) {
          assert.equal(isAccountSessionChange(s1, s2), s1.email !== s2.email);
        }
        // First status (prev === null) is always a session change
        assert.equal(isAccountSessionChange(null, s1), true);
      },
    );

    // Profile-only refresh over api.onAccountChange must NOT fire onAccountSessionChange or clear inFlightReads
    const env = installMockEnv();
    try {
      let resolveHome!: (v: { ok: true; value: { shelves: []; chips: [] } }) => void;
      let homeCalls = 0;
      let resolveInitAcct!: (v: { ok: true; value: AccountStatus }) => void;
      env.bridge.onInvoke(
        "account:status",
        () =>
          new Promise((resolve) => {
            resolveInitAcct = resolve;
          }),
      );
      env.bridge.onInvoke("music:home", () => {
        homeCalls += 1;
        return new Promise((resolve) => {
          resolveHome = resolve;
        });
      });

      const stores = await loadFreshStores();
      let rawEvents = 0;
      let sessionEvents = 0;
      const stopRaw = stores.apiMod.api.onAccountChange(() => {
        rawEvents += 1;
      });
      const stopSession = stores.apiMod.api.onAccountSessionChange(() => {
        sessionEvents += 1;
      });

      // Live onAccountChange fires BEFORE delayed initial accountStatus() resolves (B59)
      env.bridge.emitAccountChange({ connected: true });
      assert.equal(sessionEvents, 1);
      assert.equal(stores.account.getAccountStatus()?.connected, true);

      // Start an in-flight read
      const r1 = stores.apiMod.api.musicHome();
      // Profile hydration (same connected session, now with email & name) -> NOT a session change!
      env.bridge.emitAccountChange({ connected: true, email: "user@gmail.com", name: "User" });
      assert.equal(rawEvents, 2);
      assert.equal(sessionEvents, 1, "profile hydration must not emit session change");

      // Concurrent duplicate read still deduplicates (inFlightReads was NOT cleared!)
      const r2 = stores.apiMod.api.musicHome();
      assert.strictEqual(r1, r2, "profile-only refresh must not clear inFlightReads");
      assert.equal(homeCalls, 1);

      // Delayed initial accountStatus({ connected: false }) arrives late -> MUST BE IGNORED (B59)
      resolveInitAcct({ ok: true, value: { connected: false } });
      await flushMicrotasks();
      assert.equal(stores.account.getAccountStatus()?.connected, true, "stale initial accountStatus must not clobber live status");

      resolveHome({ ok: true, value: { shelves: [], chips: [] } });
      await r1;
      stopRaw();
      stopSession();
    } finally {
      env.restore();
    }
  });

  test("[FE-19][FE-20][A4] library rollback restoration, cross-account epoch isolation & keyed-store 1/200 fanout", async () => {
    // FE-19: Failed optimistic toggleLike restores prior toggled state and never overrides subsequent loadLikes() truth
    await forallAsync(
      "FE-19 failed toggleLike rollback does not poison subsequent loadLikes() server truth",
      40,
      (rng) => ({
        videoId: gens.videoId(rng),
        serverLiked: rng.bool(),
      }),
      noShrink,
      async ({ videoId, serverLiked }) => {
        const env = installMockEnv();
        try {
          let resolveLikes!: (v: { ok: true; value: string[] }) => void;
          let rejectSetLiked!: (v: { ok: false; error: string }) => void;

          env.bridge.onInvoke("account:status", () => ({ ok: true, value: { connected: true, email: "u1@test.com" } }));
          env.bridge.onInvoke(
            "library:likedIds",
            () =>
              new Promise((resolve) => {
                resolveLikes = resolve;
              }),
          );
          env.bridge.onInvoke(
            "library:setLiked",
            () =>
              new Promise((resolve) => {
                rejectSetLiked = resolve;
              }),
          );

          const stores = await loadFreshStores();
          await flushMicrotasks();
          const sub = mountExternalStore(() => stores.library.useLiked(videoId));
          assert.equal(sub.read(), false, "unloaded initially");

          // Optimistically toggle while loadLikes() is still in flight
          stores.library.toggleLike({ videoId, title: "Song", artist: "Artist", durationSec: 120 });
          assert.equal(sub.read(), true);

          // Server rejects setLiked -> rollback deletes toggled entry (never pins toggled[A] = false!)
          rejectSetLiked({ ok: false, error: "Network error" });
          await flushMicrotasks();
          assert.equal(sub.read(), false);

          // Now loadLikes() resolves with true server state
          resolveLikes({ ok: true, value: serverLiked ? [videoId] : [] });
          await flushMicrotasks();
          assert.equal(sub.read(), serverLiked, "server truth from loadLikes() must win after rolled-back toggle");
          sub.unmount();
        } finally {
          env.restore();
        }
      },
    );

    // FE-20: Account switch clears likeBusy and drops late setDisliked/edit completions from prior account
    await forallAsync(
      "FE-20 cross-account epoch isolates likeBusy, setDisliked, and edit()",
      40,
      (rng) => ({
        videoId: gens.videoId(rng),
        playlistId: `PL${gens.musicId(rng, 6, 12)}`,
      }),
      noShrink,
      async ({ videoId, playlistId }) => {
        const env = installMockEnv();
        try {
          let accountIndex = 0;
          const setLikedResolvers: Array<() => void> = [];
          const setDislikedResolvers: Array<() => void> = [];
          let renameCalls = 0;

          env.bridge.onInvoke("account:status", () => ({
            ok: true,
            value: { connected: true, email: `acct${accountIndex}@test.com` },
          }));
          env.bridge.onInvoke("library:likedIds", () => ({
            ok: true,
            value: accountIndex === 2 ? [videoId] : [],
          }));
          env.bridge.onInvoke(
            "library:setLiked",
            () =>
              new Promise((resolve) => {
                setLikedResolvers.push(() => resolve({ ok: true, value: null }));
              }),
          );
          env.bridge.onInvoke(
            "library:setDisliked",
            () =>
              new Promise((resolve) => {
                setDislikedResolvers.push(() => resolve({ ok: true, value: null }));
              }),
          );
          env.bridge.onInvoke("library:renamePlaylist", () => {
            renameCalls += 1;
            return { ok: true, value: null };
          });

          const stores = await loadFreshStores();
          await flushMicrotasks();
          const likedSub = mountExternalStore(() => stores.library.useLiked(videoId));
          const revSub = mountExternalStore(() => stores.library.useLibraryRevision());
          await flushMicrotasks();

          // Scenario 1: Account 0 starts toggleLike(A) -> switch to Account 1 -> Account 1 must NOT be blocked by likeBusy
          const track = { videoId, title: "T", artist: "A", durationSec: 100 };
          stores.library.toggleLike(track);
          assert.equal(setLikedResolvers.length, 1);

          accountIndex = 1;
          env.bridge.emitAccountChange({ connected: true, email: "acct1@test.com" });
          await flushMicrotasks();
          assert.equal(likedSub.read(), false);

          stores.library.toggleLike(track);
          assert.equal(setLikedResolvers.length, 2, "Account 1 toggleLike must not be blocked by Account 0 likeBusy");
          assert.equal(likedSub.read(), true);
          // Finish Account 1 toggle so likeBusy clears, then resolve stale Account 0 toggle
          setLikedResolvers[1]();
          setLikedResolvers[0]();
          await flushMicrotasks();

          // Scenario 2: Account 1 calls setDisliked(A, true) AND queues renamePlaylist -> switch to Account 2 (likes A)
          const dislikePromise = stores.library.setDisliked(track, true);
          const queuedRename = stores.library.renamePlaylist(playlistId, "New Name");
          await flushMicrotasks();

          accountIndex = 2;
          env.bridge.emitAccountChange({ connected: true, email: "acct2@test.com" });
          await flushMicrotasks();
          assert.equal(likedSub.read(), true, "Account 2 has track liked");
          const revAfterSwitch = revSub.read();

          // Resolve Account 1's in-flight setDisliked -> MUST NOT wipe Account 2's like or bump revision or run queued rename!
          assert.equal(setDislikedResolvers.length, 1);
          setDislikedResolvers[0]();
          const [dislikedResult, renameResult] = await Promise.all([dislikePromise, queuedRename]);
          await flushMicrotasks();

          assert.equal(dislikedResult, false, "stale setDisliked must return false");
          assert.equal(renameResult, false, "queued edit across account switch must abort");
          assert.equal(renameCalls, 0, "queued edit must never invoke IPC on new account");
          assert.equal(likedSub.read(), true, "Account 2 like MUST remain intact");
          assert.equal(revSub.read(), revAfterSwitch, "stale resolution must not bump Account 2 revision");

          likedSub.unmount();
          revSub.unmount();
        } finally {
          env.restore();
        }
      },
    );

    // A4: Keyed-store fanout proof across 200 subscribed tracks for useLiked, useHasLyrics, and usePlayingState
    const env = installMockEnv();
    try {
      env.bridge.onInvoke("account:status", () => ({ ok: true, value: { connected: true, email: "fanout@test.com" } }));
      env.bridge.onInvoke("library:likedIds", () => ({ ok: true, value: [] }));
      env.bridge.onInvoke("library:setLiked", () => ({ ok: true, value: null }));

      const stores = await loadFreshStores();
      await flushMicrotasks();
      const ids = Array.from({ length: 200 }, (_, i) => `vid${String(i).padStart(8, "0")}`);

      // 1) useLiked fanout: 1/200
      const likeSubs = ids.map((id) => mountExternalStore(() => stores.library.useLiked(id)));
      await flushMicrotasks();
      for (const s of likeSubs) s.resetCount();
      stores.library.toggleLike({ videoId: ids[73], title: "S", artist: "A", durationSec: 100 });
      const likeNotified = likeSubs.filter((s) => s.notifications > 0).length;
      assert.equal(likeNotified, 1, `useLiked fanout must notify 1/200, notified ${likeNotified}`);
      assert.equal(likeSubs[73].read(), true);
      for (const s of likeSubs) s.unmount();

      // 2) useHasLyrics fanout: 1/200 + LRU cap <= 500
      const lyricSubs = ids.map((id) => mountExternalStore(() => stores.lyricsPresence.useHasLyrics(id, false)));
      for (const s of lyricSubs) s.resetCount();
      stores.lyricsPresence.markLyricsPresence(ids[42], true);
      const lyricNotified = lyricSubs.filter((s) => s.notifications > 0).length;
      assert.equal(lyricNotified, 1, `useHasLyrics fanout must notify 1/200, notified ${lyricNotified}`);
      assert.equal(lyricSubs[42].read(), true);
      // Fill > 500 entries to exercise eviction of oldest entry (ids[42])
      for (let i = 0; i < 505; i += 1) {
        stores.lyricsPresence.markLyricsPresence(`lru${String(i).padStart(8, "0")}`, true);
      }
      assert.equal(lyricSubs[42].read(), false, "oldest lyricsPresence entry beyond 500 must evict back to fallback");
      for (const s of lyricSubs) s.unmount();

      // 3) usePlayingState fanout: switch A -> B notifies 2/200
      const playSubs = ids.map((id) => mountExternalStore(() => stores.nowPlayingContext.usePlayingState(id)));
      stores.nowPlayingContext.publishPlaying(ids[10], true);
      for (const s of playSubs) s.resetCount();
      stores.nowPlayingContext.publishPlaying(ids[99], true);
      const playNotified = playSubs.filter((s) => s.notifications > 0).length;
      assert.equal(playNotified, 2, `usePlayingState switch must notify 2/200, notified ${playNotified}`);
      assert.equal(playSubs[10].read(), null);
      assert.equal(playSubs[99].read(), true);
      for (const s of playSubs) s.unmount();
    } finally {
      env.restore();
    }
  });

  test("[B58] updater formatReleaseNotes sanitization, getTransferDisplay bounds & silent->interactive check/cooldown", async () => {
    forall(
      "formatReleaseNotes strips banners, HTML tags, CR, triple newlines, HRs, and Full Changelog URLs",
      400,
      (rng) => {
        const blocks = rng.array(
          () =>
            rng.pick([
              "![banner](https://example.com/banner.png)",
              "![img]<span>(https://evil.com/x.png)",
              "<div align='center'><img src='x' /></div>",
              "## What's Changed",
              "- Fixed **bold** and `code` with [link](https://example.com)",
              "---",
              "***",
              "___",
              "**Full Changelog**: https://github.com/maynut02/MeloDesk/compare/v0.2.1...v0.2.2",
              "전체 변경 내역: https://github.com/maynut02/MeloDesk/commits",
              "Plain line\rwith bare CR",
              "Line A\r\n\r\n\r\n\r\nLine B",
              "한국어 릴리즈 노트",
            ]),
          0,
          10,
        );
        return blocks.join(rng.pick(["\n", "\r\n", "\r", "\n\n\n"]));
      },
      shrinkString,
      (raw) => {
        const out = formatReleaseNotes(raw);
        assert.equal(out.includes("\r"), false, `formatReleaseNotes output must contain ZERO \\r: ${JSON.stringify(out)}`);
        assert.equal(/!\[[^\]]*\]\([^)]+\)/.test(out), false, `markdown image leaked: ${JSON.stringify(out)}`);
        assert.equal(/<[^>]+>/.test(out), false, `HTML tag leaked: ${JSON.stringify(out)}`);
        assert.equal(out.includes("\n\n\n"), false, `triple newline leaked: ${JSON.stringify(out)}`);
    for (const line of out.split("\n")) {
          assert.equal(/^[-*_]{3,}$/.test(line.trim()), false, `HR leaked: ${line}`);
          assert.equal(
            /^(?:\*\*)?(?:전체 변경 내역|전체 커밋|Full Changelog)(?:\*\*)?:\s*https?:\/\//i.test(line.trim()),
            false,
            `Full Changelog URL leaked: ${line}`,
          );
        }
      },
    );
  });

  test("[B58] updater getTransferDisplay finite bounds & silent->interactive check/cooldown", async () => {
    forall(
      "getTransferDisplay & formatBytesMb keep finite percent in [0,100] and ratio in [0,1]",
      400,
      (rng) => {
        const status = rng.pick<UpdaterStatus>([
          "idle",
          "checking",
          "up-to-date",
          "available",
          "downloading",
          "verifying",
          "installing",
          "error",
        ]);
        const progress: UpdateProgress | null = rng.bool(0.2)
          ? null
          : {
              stage: rng.pick(["downloading", "verifying", "installing", "error"]),
              downloadedBytes: gens.adversarialNumber(rng),
              totalBytes: rng.bool(0.3) ? null : gens.adversarialNumber(rng),
              percent: rng.bool(0.3) ? null : gens.adversarialNumber(rng),
            };
        return { status, progress };
      },
      noShrink,
      ({ status, progress }) => {
        const display = getTransferDisplay(status, progress);
        if (display.rawPercent !== null) {
          assert.ok(
            Number.isFinite(display.rawPercent) && display.rawPercent >= 0 && display.rawPercent <= 100,
            `rawPercent out of [0,100]: ${display.rawPercent}`,
          );
        }
        assert.ok(
          Number.isFinite(display.progressRatio) && display.progressRatio >= 0 && display.progressRatio <= 1,
          `progressRatio out of [0,1]: ${display.progressRatio}`,
        );
        assert.equal(display.counter.includes("NaN"), false, `counter contains NaN: "${display.counter}"`);
        assert.equal(display.counter.includes("Infinity"), false, `counter contains Infinity: "${display.counter}"`);
        assert.equal(formatBytesMb(NaN), "0.0");
        assert.equal(formatPublishedDate("not-a-date"), null);
      },
    );

    // Stateful checkForUpdates silent->interactive promotion + About 10s cooldown
    const env = installMockEnv();
    try {
      let checkCalls = 0;
      let resolveCheck!: (v: { ok: true; value: UpdateCheckResult }) => void;
      env.bridge.onInvoke("app:info", () => ({
        ok: true,
        value: { version: "0.2.2", repositoryUrl: "https://github.com/maynut02/MeloDesk", releasesUrl: "https://github.com/maynut02/MeloDesk/releases" },
      }));
      env.bridge.onInvoke("app:checkUpdate", () => {
        checkCalls += 1;
        return new Promise((resolve) => {
          resolveCheck = resolve;
        });
      });

      const { updater } = await loadFreshStores();
      const sub = mountExternalStore(() => updater.useUpdaterState());

      // Silent check starts without changing status to "checking"
      const pSilent = updater.checkForUpdates({ silent: true });
      assert.equal(checkCalls, 1);
      assert.equal(sub.read().status, "idle");

      // Interactive check while silent check is in flight reuses SAME promise (1 IPC) and promotes to "checking"
      const pInteractive = updater.checkForUpdates({ silent: false });
      assert.strictEqual(pInteractive, pSilent, "interactive check must reuse in-flight silent check promise");
      assert.equal(checkCalls, 1);
      assert.equal(sub.read().status, "checking");

      // Calling checkForUpdatesOnAboutOpen while "checking" skips duplicate IPC
      await updater.checkForUpdatesOnAboutOpen();
      assert.equal(checkCalls, 1);

      resolveCheck({
        ok: true,
        value: {
          currentVersion: "0.2.2",
          latestVersion: "0.2.2",
          hasUpdate: false,
          publishedAt: "2026-04-01T00:00:00Z",
          releaseNotes: "",
          releaseUrl: "https://github.com/maynut02/MeloDesk/releases",
          assetName: null,
          assetSize: null,
          canInstall: false,
        },
      });
      await pInteractive;
      assert.equal(sub.read().status, "up-to-date");

      // Immediate About re-entry within 10s cooldown skips network call
      await updater.checkForUpdatesOnAboutOpen();
      assert.equal(checkCalls, 1, "About auto-check must respect 10s cooldown when up-to-date");
      sub.unmount();
    } finally {
      env.restore();
    }
  });

  test("[B59][B01] airplay, searchHistory & toast store invariants", async () => {
    const env = installMockEnv();
    try {
      const initialAirPlay: AirPlayState = {
        status: "disconnected",
        speakers: [],
        activeSpeaker: null,
        latencyMs: 100,
        effectiveLeadMs: null,
        timing: null,
        error: null,
      };
      env.bridge.onInvoke("airplay:state", () => ({ ok: true, value: initialAirPlay }));

      const stores = await loadFreshStores();
      const apSub = mountExternalStore(() => stores.airplay.useAirPlayState());
      const toastSub = mountExternalStore(() => stores.toast.useToast());
      await flushMicrotasks();

      // Identical AirPlay state emits 0 notifications
      apSub.resetCount();
      env.bridge.emitAirPlayState({ ...initialAirPlay });
      assert.equal(apSub.notifications, 0, "identical AirPlayState must not notify");
      assert.equal(stores.airplay.isAirPlayVolumeActive(), false);

      // Connected state activates AirPlay volume sync & describes speaker
      const speaker = {
        id: "hp-1",
        name: "Living Room",
        address: "192.168.1.50",
        port: 7000,
        deviceKind: "homepod-mini" as AirPlayDeviceKind,
      };
      env.bridge.emitAirPlayState({
        ...initialAirPlay,
        status: "connected",
        speakers: [speaker],
        activeSpeaker: speaker,
        effectiveLeadMs: 112,
        timing: "PTP",
      });
      assert.equal(apSub.notifications, 1);
      assert.equal(stores.airplay.isAirPlayVolumeActive(), true);
      assert.equal(stores.airplay.describeAirPlaySpeaker(speaker, apSub.read()), "연결됨, PTP 112ms");

      // Error state shows toast once; duplicate error does not duplicate toast
      const prevToastId = toastSub.read()?.id ?? 0;
      const errState: AirPlayState = { ...initialAirPlay, status: "error", error: "연결에 실패했습니다" };
      env.bridge.emitAirPlayState(errState);
      const afterFirstErr = toastSub.read();
      assert.ok(afterFirstErr && afterFirstErr.id > prevToastId && afterFirstErr.tone === "error");
      env.bridge.emitAirPlayState({ ...errState });
      assert.equal(toastSub.read()?.id, afterFirstErr.id, "identical error must not re-toast");

      apSub.unmount();
      toastSub.unmount();

      // searchHistory MRU, trimmed, non-empty, unique, <= 10
      const shSub = mountExternalStore(() => stores.searchHistory.useSearchHistory());
      forall(
        "searchHistory invariants across add/remove operations",
        250,
        (rng) =>
          rng.array(
            () => ({
              op: rng.bool(0.75) ? ("add" as const) : ("remove" as const),
              query: rng.pick(["", "   ", "  아이유  ", "NewJeans", "YOASOBI", "q1", "q2", "q3", "q4", "q5", "q6", "q7", "q8", "q9", "q10", "q11", "q12"]),
            }),
            1,
            25,
          ),
        (ops) => shrinkArray(ops),
        (ops) => {
          for (const { op, query } of ops) {
            if (op === "add") {
              stores.searchHistory.addSearchHistory(query);
              const trimmed = query.trim();
              if (trimmed) {
                assert.equal(shSub.read()[0], trimmed, "added query must move to MRU front");
              }
            } else {
              stores.searchHistory.removeSearchHistory(query);
            }
            const cur = shSub.read();
            assert.ok(cur.length <= 10, `searchHistory exceeded max 10: ${cur.length}`);
            assert.equal(new Set(cur).size, cur.length, "searchHistory entries must be unique");
            for (const entry of cur) {
              assert.ok(entry.length > 0 && entry === entry.trim(), `untrimmed/empty entry: ${JSON.stringify(entry)}`);
            }
          }
        },
      );
      shSub.unmount();
    } finally {
      env.restore();
    }
  });

  test("[B61] scripts/bump-version.mjs --check passes on repo and round-trips all 5 manifest formats in isolated temp dir", () => {
    const repoRoot = process.env.MELODESK_REPO_ROOT ?? process.cwd();
    const scriptSrc = path.join(repoRoot, "scripts", "bump-version.mjs");

    // 1) Read-only --check on real repo must pass
    const checkReal = spawnSync(process.execPath, [scriptSrc, "--check"], {
      cwd: repoRoot,
      encoding: "utf8",
    });
    assert.equal(checkReal.status, 0, `bump-version --check failed:\n${checkReal.stdout}\n${checkReal.stderr}`);

    // 2) Isolated temp sandbox testing semver validation & all-5-manifest round-trip
    const sandbox = fs.mkdtempSync(path.join(os.tmpdir(), "melodesk-bump-test-"));
    try {
      fs.mkdirSync(path.join(sandbox, "scripts"), { recursive: true });
      fs.mkdirSync(path.join(sandbox, "src-tauri"), { recursive: true });
      fs.copyFileSync(scriptSrc, path.join(sandbox, "scripts", "bump-version.mjs"));
      fs.copyFileSync(path.join(repoRoot, "package.json"), path.join(sandbox, "package.json"));
      fs.copyFileSync(path.join(repoRoot, "package-lock.json"), path.join(sandbox, "package-lock.json"));
      fs.copyFileSync(path.join(repoRoot, "src-tauri", "Cargo.toml"), path.join(sandbox, "src-tauri", "Cargo.toml"));
      fs.copyFileSync(path.join(repoRoot, "src-tauri", "Cargo.lock"), path.join(sandbox, "src-tauri", "Cargo.lock"));
      fs.copyFileSync(path.join(repoRoot, "src-tauri", "tauri.conf.json"), path.join(sandbox, "src-tauri", "tauri.conf.json"));

      const sandboxScript = path.join(sandbox, "scripts", "bump-version.mjs");

      // Invalid semver strings must fail closed with non-zero exit
      for (const badVer of ["v1.0.0", "01.2.3", "1.2.3+build", "not-semver"]) {
        const res = spawnSync(process.execPath, [sandboxScript, badVer], { cwd: sandbox, encoding: "utf8" });
        assert.notEqual(res.status, 0, `invalid semver "${badVer}" must be rejected`);
      }

      // Valid semver versions round-trip all 5 manifests and pass --check
      for (const goodVer of ["0.3.0-beta.1", "1.0.0"]) {
        const bump = spawnSync(process.execPath, [sandboxScript, goodVer], { cwd: sandbox, encoding: "utf8" });
        assert.equal(bump.status, 0, `bump to ${goodVer} failed:\n${bump.stderr}`);
        const verify = spawnSync(process.execPath, [sandboxScript, "--check"], { cwd: sandbox, encoding: "utf8" });
        assert.equal(verify.status, 0, `--check after bump to ${goodVer} failed:\n${verify.stderr}`);
        assert.ok(verify.stdout.includes(`all 5 files match version ${goodVer}`));
      }
    } finally {
      fs.rmSync(sandbox, { recursive: true, force: true });
    }
  });

  test("[EQ-GRAPH] eqGraph Fritsch-Carlson spline is bounded, monotone without overshoot, and round-trips dB <-> Y", () => {
    for (let step = -24; step <= 24; step += 1) {
      const db = step * 0.5;
      const y = eqGainToY(db);
      assert.ok(y >= EQ_PLOT_TOP && y <= EQ_PLOT_BOTTOM, `y ${y} out of plot bounds for ${db}dB`);
      assert.equal(eqYToGain(y), db === 0 ? 0 : db, `round-trip mismatch for ${db}dB`);
    }

    EQ_BAND_XS.forEach((x, idx) => {
      assert.equal(eqNearestBand(x), idx);
    });
    for (const badX of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY, -999, 9999]) {
      const idx = eqNearestBand(badX);
      assert.ok(Number.isInteger(idx) && idx >= 0 && idx < EQ_BAND_XS.length);
    }

    forall(
      "clampEqDb & buildEqSplinePaths never overshoot segment bounds or plot [EQ_PLOT_TOP, EQ_PLOT_BOTTOM]",
      300,
      (rng) =>
        rng.weighted<EqBands>([
          [5, () => [rng.float(-12, 12), rng.float(-12, 12), rng.float(-12, 12), rng.float(-12, 12), rng.float(-12, 12)]],
          [2, () => [12, -12, 12, -12, 12]],
          [2, () => [-12, 12, -12, 12, -12]],
          [1, () => [12, 12, -12, -12, 12]],
          [1, () => [gens.adversarialNumber(rng), -0.2, 0, 12.9, -12.9]],
        ]),
      noShrink,
      (rawBands) => {
        const bands = rawBands.map(clampEqDb) as unknown as EqBands;
        for (const v of bands) {
          assert.ok(Number.isFinite(v) && v >= -12 && v <= 12 && Math.round(v * 2) === v * 2 && !Object.is(v, -0));
        }

        const { points, linePath, areaPath } = buildEqSplinePaths(bands);
        assert.equal(points.length, 5);
        assert.ok(areaPath.startsWith(linePath) && areaPath.endsWith("Z"));

        // Parse every cubic Bezier segment and verify Fritsch-Carlson zero-overshoot across sampled t in [0, 1]
        const cubicRe = /C\s+([\d.-]+)\s+([\d.-]+),\s+([\d.-]+)\s+([\d.-]+),\s+([\d.-]+)\s+([\d.-]+)/g;
        const segments = [...linePath.matchAll(cubicRe)];
        assert.equal(segments.length, 4, `expected 4 cubic segments, got ${segments.length}`);

        for (let i = 0; i < 4; i += 1) {
          const y0 = points[i].y;
          const y3 = points[i + 1].y;
          const cp1y = Number(segments[i][2]);
          const cp2y = Number(segments[i][4]);
          const endY = Number(segments[i][6]);
          assert.ok(Math.abs(endY - y3) <= 0.02);

          const lo = Math.min(y0, y3) - 0.05;
          const hi = Math.max(y0, y3) + 0.05;
          for (let k = 0; k <= 20; k += 1) {
            const t = k / 20;
            const mt = 1 - t;
            const y =
              mt * mt * mt * y0 +
              3 * mt * mt * t * cp1y +
              3 * mt * t * t * cp2y +
              t * t * t * y3;
            assert.ok(y >= lo && y <= hi, `spline overshoot on seg ${i} t=${t}: y=${y} outside [${lo}, ${hi}]`);
            assert.ok(y >= EQ_PLOT_TOP - 0.05 && y <= EQ_PLOT_BOTTOM + 0.05);
          }
        }
      },
    );

    // Regression guard: EQ controls inside SettingsMenu's backdrop-filter + ScrollFade mask-image
    // must never animate opacity/transform (which spawns ActiveOpacityAnimation/Overlap mask RenderPasses
    // and causes full-panel flicker in Windows WebView2 DirectComposition).
    const repoRoot = process.env.MELODESK_REPO_ROOT ?? process.cwd();
    const topBarCss = fs.readFileSync(path.join(repoRoot, "src", "components", "topbar", "TopBar.module.css"), "utf8");
    const eqNodeHaloBlock = topBarCss.match(/\.eqNodeHalo\s*\{[^}]*\}/)?.[0] ?? "";
    assert.ok(eqNodeHaloBlock.includes("transition: fill"), "eqNodeHalo must animate fill, not opacity");
    assert.doesNotMatch(eqNodeHaloBlock, /transition:[^;]*opacity/);
    const eqGraphCardBlock = topBarCss.match(/\.eqGraphCard\s*\{[^}]*\}/)?.[0] ?? "";
    assert.ok(eqGraphCardBlock.includes("contain: layout paint style;"), "eqGraphCard must isolate paint/layout");
    const eqResetBlock = topBarCss.match(/\.eqPanel\s+\.eqReset\s*\{[^}]*\}/)?.[0] ?? "";
    assert.ok(eqResetBlock.length > 0, ".eqPanel .eqReset must override Button.module.css with higher specificity");
    assert.doesNotMatch(eqResetBlock, /transition:[^;]*(opacity|transform)/);
    const playbackSummaryBlock = topBarCss.match(/\.accountSummary,\s*\.playbackSummary\s*\{[^}]*\}/)?.[0] ?? "";
    assert.ok(
      playbackSummaryBlock.includes("white-space: nowrap;"),
      "playbackSummary must stay single-line so EQ changes never resize depth 0 / --first-height",
    );
  });
});
