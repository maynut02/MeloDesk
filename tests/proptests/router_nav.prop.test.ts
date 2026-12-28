import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  browseHref,
  browsePage,
  musicHref,
  musicPage,
  playHref,
  playVideoId,
  searchHref,
  songSearchHref,
} from "@/lib/routes";
import type { MusicLinkKind } from "@/lib/music";
import { videoIdFromLink } from "@/lib/youtube";
import { forall, forallAsync, gens, noShrink, shrinkOps, shrinkString, type SplitMix64 } from "./harness";
import { createHookRenderer, installMockEnv, loadFreshRouter, mountExternalStore } from "./mockEnv";

type RouterOp =
  | { kind: "push"; href: string }
  | { kind: "replace"; href: string }
  | { kind: "setAddressPush"; href: string }
  | { kind: "setAddressReplace"; href: string }
  | { kind: "back" }
  | { kind: "forward" }
  | { kind: "invalidPush"; href: string };

const ADVERSARIAL_PATHS = [
  "",
  "explore",
  "//evil.com",
  "//evil.com/path",
  "/\\evil.com",
  "/\t/evil.com",
  "/\n/evil.com",
  "/\r/evil.com",
  "/\t\\evil.com",
  "/\r\n//evil.com",
  "/\x00/play",
  "/\x1f/play",
  "/\x7f/play",
  "http://evil.com/",
  "https://evil.com/explore",
  "javascript:alert(1)",
  "data:text/html,<script>alert(1)</script>",
  "blob:https://evil.com/1",
];

function genRouterOp(rng: SplitMix64): RouterOp {
  return rng.weighted<RouterOp>([
    [4, () => ({ kind: "push", href: gens.appPath(rng) })],
    [2, () => ({ kind: "replace", href: gens.appPath(rng) })],
    [2, () => ({ kind: "setAddressPush", href: playHref(gens.videoId(rng)) })],
    [2, () => ({ kind: "setAddressReplace", href: playHref(gens.videoId(rng)) })],
    [3, () => ({ kind: "back" })],
    [2, () => ({ kind: "forward" })],
    [1, () => ({ kind: "invalidPush", href: rng.pick(ADVERSARIAL_PATHS) })],
  ]);
}

function hasControlChar(s: string): boolean {
  for (let i = 0; i < s.length; i += 1) {
    const code = s.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

describe("router.tsx, routes.ts & youtube.ts property suite (FE-01..FE-05, B01, B55, B56)", () => {
  test("[FE-03][B55] isAppPath rejects control chars, protocol-relative, cross-origin and non-strings", async () => {
    const env = installMockEnv({ href: "http://localhost:1420/" });
    try {
      const { isAppPath } = await loadFreshRouter();

      // Explicit adversarial cases (tab/LF/CR/backslash/null/DEL/scheme/protocol-relative)
      for (const bad of ADVERSARIAL_PATHS) {
        assert.equal(isAppPath(bad), false, `isAppPath must reject ${JSON.stringify(bad)}`);
      }
      for (const nonStr of [null, undefined, 0, 123, {}, [], true]) {
        assert.equal(isAppPath(nonStr), false);
      }

      forall(
        "isAppPath adversarial fuzzed inputs never allow cross-origin or control chars",
        600,
        (rng) =>
          rng.weighted<string>([
            [3, () => gens.appPath(rng)],
            [
              3,
              () => {
                const ctrl = String.fromCharCode(rng.bool(0.15) ? 0x7f : rng.int(0, 0x1f));
                const prefix = rng.pick(["/", "/a", ""]);
                const suffix = rng.pick(["/evil.com", "\\evil.com", "foo", ""]);
                return `${prefix}${ctrl}${suffix}`;
              },
            ],
            [
              2,
              () =>
                rng.pick(["//", "/\\", "///", "/\\/", "http://", "https://", "javascript:", "ftp://"]) +
                rng.string("abcdefghijklmnopqrstuvwxyz.-/:\\", 1, 20),
            ],
            [2, () => rng.string("/\\abcdefghijklmnopqrstuvwxyz0123456789?=&%#-_.\t\r\n", 0, 32)],
          ]),
        shrinkString,
        (candidate) => {
          const accepted = isAppPath(candidate);
          if (accepted) {
            assert.ok(candidate.startsWith("/"), "accepted path must start with '/'");
            assert.ok(!candidate.startsWith("//"), "must reject '//'");
            assert.ok(!candidate.startsWith("/\\"), "must reject '/\\'");
            assert.equal(hasControlChar(candidate), false, "must reject ASCII control chars");
            const resolved = new URL(candidate, env.location.origin);
            assert.equal(resolved.origin, env.location.origin, "must resolve to same origin");
          }
        },
      );
    } finally {
      env.restore();
    }
  });

  test("[FE-03] failed history.pushState leaves maxIdx and navSnapshot unchanged", async () => {
    await forallAsync(
      "pre-throw safety on pushState SecurityError",
      60,
      (rng) => ({
        prefix: rng.array(() => gens.appPath(rng), 0, 4),
        failingPath: gens.appPath(rng),
        afterReplace: gens.appPath(rng),
      }),
      noShrink,
      async ({ prefix, failingPath, afterReplace }) => {
        const env = installMockEnv({ href: "http://localhost:1420/" });
        try {
          const mod = await loadFreshRouter();
          const router = mod.useRouter();
          const nav = mountExternalStore(() => mod.useHistoryNav());
          const page = mountExternalStore(() => mod.usePage());

          for (const p of prefix) router.push(p);
          const beforeNav = { ...nav.read() };
          const beforePage = page.read();
          const beforePos = env.history.pos;
          const beforeLen = env.history.length;
          const beforeStored = env.sessionStorage.getItem("melodesk:router:maxIdx");

          env.history.throwOnPush = new DOMException("Simulated SecurityError", "SecurityError");
          assert.throws(() => router.push(failingPath), /SecurityError/);

          assert.deepEqual(nav.read(), beforeNav, "navSnapshot must not change after failed pushState");
          assert.equal(page.read(), beforePage);
          assert.equal(env.history.pos, beforePos);
          assert.equal(env.history.length, beforeLen);
          assert.equal(env.sessionStorage.getItem("melodesk:router:maxIdx"), beforeStored);

          // Follow-up replace must STILL report exact canForward (false at stack top)
          router.replace(afterReplace);
          assert.equal(nav.read().canBack, env.history.pos > 0);
          assert.equal(nav.read().canForward, env.history.pos < env.history.length - 1);
          nav.unmount();
          page.unmount();
        } finally {
          env.restore();
        }
      },
    );
  });

  test("메인 창을 다시 열면 재생 패널을 접어도 아래 페이지와 앞으로 가기 기록이 남는다", async () => {
    const env = installMockEnv({ href: "http://localhost:1420/" });
    try {
      const mod = await loadFreshRouter();
      const panel = playHref("aaaaaaaaaaa");
      const page = "/search?q=music";
      await mod.restoreNavigation({ urls: ["/", page, panel], index: 2, scroll: 0 });
      const state = env.history.state;
      assert.ok(state && typeof state === "object" && "page" in state && "pageKey" in state);
      assert.equal(env.location.pathname, panel);
      assert.equal(state.page, page);
      mod.useRouter().back();
      await env.flushHistory();
      assert.equal(env.location.pathname + env.location.search, page);
      const restored = env.history.state;
      assert.ok(restored && typeof restored === "object" && "pageKey" in restored);
      assert.equal(restored.pageKey, state.pageKey);
      mod.useRouter().forward();
      await env.flushHistory();
      assert.equal(env.location.pathname, panel);

      await mod.restoreNavigation({ urls: ["/", "//external.invalid"], index: 1, scroll: 0 });
      assert.equal(env.location.pathname, panel);
      assert.equal(env.history.length, 3);
    } finally {
      env.restore();
    }
  });

  test("[FE-01][B55] Router history stack model check across push/replace/setAddress/back/forward", async () => {
    await forallAsync(
      "Router state machine matches browser History stack",
      80,
      (rng) => rng.array(() => genRouterOp(rng), 1, 25),
      shrinkOps,
      async (ops) => {
        const env = installMockEnv({ href: "http://localhost:1420/" });
        try {
          const mod = await loadFreshRouter();
          const router = mod.useRouter();
          const nav = mountExternalStore(() => mod.useHistoryNav());
          const page = mountExternalStore(() => mod.usePage());
          const pathname = mountExternalStore(() => mod.usePathname());

          const checkSync = (label: string) => {
            const st = env.history.state as { page: string; pageKey: string; idx: number };
            assert.equal(st.idx, env.history.pos, `${label}: state.idx === history.pos`);
            assert.equal(nav.read().canBack, env.history.pos > 0, `${label}: canBack`);
            assert.equal(nav.read().canForward, env.history.pos < env.history.length - 1, `${label}: canForward`);
            assert.equal(pathname.read(), env.location.pathname, `${label}: pathname`);
            assert.equal(page.read(), st.page, `${label}: page`);
          };

          checkSync("init");

          for (let i = 0; i < ops.length; i += 1) {
            const op = ops[i];
            const prevState = env.history.state as { page: string; pageKey: string; idx: number };
            if (op.kind === "push") {
              router.push(op.href);
            } else if (op.kind === "replace") {
              router.replace(op.href);
            } else if (op.kind === "setAddressPush") {
              mod.setAddress("push", op.href, { nowPlayingPanel: true });
              const cur = env.history.state as { page: string; pageKey: string };
              assert.equal(cur.page, prevState.page, "setAddress(push) must preserve underlying page");
              assert.equal(cur.pageKey, prevState.pageKey, "setAddress(push) must preserve pageKey");
              assert.equal(env.location.pathname, new URL(op.href, env.location.origin).pathname);
            } else if (op.kind === "setAddressReplace") {
              mod.setAddress("replace", op.href);
              const cur = env.history.state as { page: string; pageKey: string };
              assert.equal(cur.page, prevState.page, "setAddress(replace) must preserve underlying page");
              assert.equal(cur.pageKey, prevState.pageKey, "setAddress(replace) must preserve pageKey");
            } else if (op.kind === "back") {
              router.back();
              await env.flushHistory();
            } else if (op.kind === "forward") {
              router.forward();
              await env.flushHistory();
            } else if (op.kind === "invalidPush") {
              const beforeLen = env.history.length;
              const beforePos = env.history.pos;
              router.push(op.href);
              router.replace(op.href);
              assert.equal(env.history.length, beforeLen, "invalid path must not push");
              assert.equal(env.history.pos, beforePos, "invalid path must not move");
            }
            checkSync(`step ${i} (${op.kind})`);
          }

          nav.unmount();
          page.unmount();
          pathname.unmount();
        } finally {
          env.restore();
        }
      },
    );
  });

  test("[FE-02][B55] null-state hash popstate and page reload preserve canBack/canForward/pageKey", async () => {
    await forallAsync(
      "hash navigation and reload preserve history nav invariants",
      60,
      (rng) => ({
        paths: rng.array(() => gens.appPath(rng), 1, 5),
        backSteps: rng.int(0, 4),
        hash: `section-${rng.int(1, 50)}`,
        doHashBeforeReload: rng.bool(),
      }),
      noShrink,
      async ({ paths, backSteps, hash, doHashBeforeReload }) => {
        const env = installMockEnv({ href: "http://localhost:1420/" });
        try {
          const mod1 = await loadFreshRouter();
          const router1 = mod1.useRouter();
          const nav1 = mountExternalStore(() => mod1.useHistoryNav());

          for (const p of paths) router1.push(p);

          if (doHashBeforeReload) {
            const beforeState = env.history.state as { page: string; pageKey: string; idx: number };
            env.history.navigateHash(hash);
            const afterState = env.history.state as { page: string; pageKey: string; idx: number };
            assert.equal(afterState.page, beforeState.page, "hash nav keeps underlying page");
            assert.equal(afterState.pageKey, beforeState.pageKey, "hash nav preserves pageKey");
            assert.equal(afterState.idx, env.history.pos, "hash nav must not reset idx to 0");
            assert.equal(nav1.read().canBack, env.history.pos > 0);
            assert.equal(nav1.read().canForward, env.history.pos < env.history.length - 1);
          }

          const steps = Math.min(backSteps, env.history.pos);
          for (let i = 0; i < steps; i += 1) {
            router1.back();
            await env.flushHistory();
          }
          assert.equal(nav1.read().canBack, env.history.pos > 0);
          assert.equal(nav1.read().canForward, env.history.pos < env.history.length - 1);
          nav1.unmount();

          // Simulate browser page reload (same history stack + sessionStorage, fresh router module)
          env.simulateReload();
          const mod2 = await loadFreshRouter();
          const nav2 = mountExternalStore(() => mod2.useHistoryNav());
          assert.equal(nav2.read().canBack, env.history.pos > 0, "post-reload canBack must match stack");
          assert.equal(
            nav2.read().canForward,
            env.history.pos < env.history.length - 1,
            "post-reload canForward must match stack via sessionStorage maxIdx",
          );
          nav2.unmount();
        } finally {
          env.restore();
        }
      },
    );
  });

  test("[FE-04][B55] PageOutlet Activity cache maintains 1..5 LRU, unique keys, and unique active visible mode", async () => {
    await forallAsync(
      "PageOutlet LRU Activity invariants",
      60,
      (rng) => rng.array(() => genRouterOp(rng), 2, 28),
      shrinkOps,
      async (ops) => {
        const env = installMockEnv({ href: "http://localhost:1420/" });
        try {
          const mod = await loadFreshRouter();
          const router = mod.useRouter();
          const renderOutlet = createHookRenderer(() => mod.PageOutlet({ render: (url) => url.pathname }));

          // Reference LRU model of pageKeys
          const modelLru: string[] = [];
          const checkOutlet = (stepLabel: string) => {
            const st = env.history.state as { page: string; pageKey: string };
            const idx = modelLru.indexOf(st.pageKey);
            if (idx !== -1) modelLru.splice(idx, 1);
            modelLru.push(st.pageKey);
            if (modelLru.length > 5) modelLru.splice(0, modelLru.length - 5);

            const elements = renderOutlet() as unknown as Array<{
              key: string;
              props: { mode: "visible" | "hidden" };
            }>;
            assert.ok(elements.length >= 1 && elements.length <= 5, `${stepLabel}: 1 <= len <= 5`);
            const keys = elements.map((el) => el.key);
            assert.equal(new Set(keys).size, keys.length, `${stepLabel}: unique pageKeys`);
            assert.deepEqual(keys, modelLru, `${stepLabel}: exact LRU order`);
            assert.equal(keys.at(-1), st.pageKey, `${stepLabel}: active current is last & never evicted`);
            const visible = elements.filter((el) => el.props.mode === "visible");
            assert.equal(visible.length, 1, `${stepLabel}: uniquely one visible Activity`);
            assert.equal(visible[0].key, st.pageKey, `${stepLabel}: visible Activity is current`);
          };

          checkOutlet("init");
          for (let i = 0; i < ops.length; i += 1) {
            const op = ops[i];
            if (op.kind === "push") router.push(op.href);
            else if (op.kind === "replace") router.replace(op.href);
            else if (op.kind === "setAddressPush") mod.setAddress("push", op.href);
            else if (op.kind === "setAddressReplace") mod.setAddress("replace", op.href);
            else if (op.kind === "back") {
              router.back();
              await env.flushHistory();
            } else if (op.kind === "forward") {
              router.forward();
              await env.flushHistory();
            }
            checkOutlet(`step ${i} (${op.kind})`);
          }
        } finally {
          env.restore();
        }
      },
    );
  });

  test("[B01] EmbeddedQueue navigation without history.back() lands on target; back()+push() demonstrably races", async () => {
    await forallAsync(
      "B01 expand(/play/v) -> push(target) lands cleanly without async popstate clobber",
      60,
      (rng) => ({
        baseRoute: gens.appPath(rng),
        videoId: gens.videoId(rng),
        target: rng.pick([
          musicHref({ kind: "album", id: `MPREb_${gens.musicId(rng, 6, 12)}` }),
          musicHref({ kind: "artist", id: `UC${gens.musicId(rng, 10, 16)}` }),
        ]),
      }),
      noShrink,
      async ({ baseRoute, videoId, target }) => {
        // 1) Fixed behavior (SongPlayer does NOT pass onCollapse/history.back() before push)
        const envSafe = installMockEnv({ href: "http://localhost:1420/" });
        try {
          const mod = await loadFreshRouter();
          const router = mod.useRouter();
          const page = mountExternalStore(() => mod.usePage());

          if (baseRoute !== "/") router.push(baseRoute);
          mod.setAddress("push", playHref(videoId), { nowPlayingPanel: true });
          assert.equal(playVideoId(envSafe.location.pathname), videoId);

          // Navigate directly to Album/Artist target
          router.push(target);
          await envSafe.flushHistory();

          assert.equal(envSafe.location.pathname, target, "location must remain on target");
          assert.equal(page.read(), target, "entry.page must equal target");
          assert.equal(playVideoId(envSafe.location.pathname), null, "play overlay must be collapsed");
          page.unmount();
        } finally {
          envSafe.restore();
        }

        // 2) Regression proof: calling history.back() right before router.push(target) races and reverts location
        const envRace = installMockEnv({ href: "http://localhost:1420/" });
        try {
          const mod = await loadFreshRouter();
          const router = mod.useRouter();
          if (baseRoute !== "/") router.push(baseRoute);
          mod.setAddress("push", playHref(videoId), { nowPlayingPanel: true });

          // Buggy sequence from pre-937e0f8: onCollapse (history.back) then router.push(target)
          window.history.back();
          router.push(target);
          assert.equal(envRace.location.pathname, target, "synchronously at target before queued popstate fires");
          await envRace.flushHistory();

          assert.notEqual(
            envRace.location.pathname,
            target,
            "async popstate from history.back() clobbers target (regression proof for B01)",
          );
        } finally {
          envRace.restore();
        }
      },
    );
  });

  test("[FE-05][B56] routes.ts round-trips, percent-encoded rejection & youtube.ts videoIdFromLink", () => {
    forall(
      "playHref/musicHref/browseHref/searchHref round-trips and rejection of invalid/percent-encoded IDs",
      500,
      (rng) => ({
        videoId: gens.videoId(rng),
        kind: rng.pick<MusicLinkKind>(["album", "artist", "playlist"]),
        musicId: gens.musicId(rng, 2, 32),
        browseId: gens.musicId(rng, 2, 24),
        browseParams: gens.browseParams(rng, 40),
        query: rng.pick(["밤양갱", "IU & SUGA", "a/b?c=1&d=2", "hello world", "アイドル"]),
      }),
      noShrink,
      ({ videoId, kind, musicId, browseId, browseParams, query }) => {
        // playHref <-> playVideoId
        const pHref = playHref(videoId);
        assert.equal(playVideoId(pHref), videoId);
        assert.equal(playVideoId(`/play/${videoId.slice(0, 10)}`), null);
        assert.equal(playVideoId(`/play/${videoId}x`), null);
        assert.equal(playVideoId(`/play/${videoId.slice(0, 9)}%2F`), null);
        assert.equal(playVideoId(`/play/${videoId}/extra`), null);

        // musicHref <-> musicPage
        const mHref = musicHref({ kind, id: musicId });
        assert.deepEqual(musicPage(mHref), { kind, id: musicId });
        assert.equal(musicPage(`/${kind}/bad%20id`), null);
        assert.equal(musicPage(`/${kind}/bad/nested`), null);
        assert.equal(musicPage(`/unknown/${musicId}`), null);

        // browseHref <-> browsePage
        const bHref = browseHref({ id: browseId, params: browseParams });
        const bUrl = new URL(bHref, "http://localhost:1420");
        assert.deepEqual(browsePage(bUrl), { id: browseId, params: browseParams });
        assert.equal(browsePage(new URL(`/browse/${browseId}?p=bad%20space!`, "http://localhost:1420")), null);
        assert.equal(browsePage(new URL("/browse/bad%2Fid", "http://localhost:1420")), null);

        // searchHref / songSearchHref
        const sUrl = new URL(searchHref(query), "http://localhost:1420");
        assert.equal(sUrl.pathname, "/search");
        assert.equal(sUrl.searchParams.get("q"), query);
        const songUrl = new URL(songSearchHref(query), "http://localhost:1420");
        assert.equal(songUrl.searchParams.get("q"), query);
        assert.equal(songUrl.searchParams.get("only"), "songs");
      },
    );

    forall(
      "videoIdFromLink rejects bare words & untrusted hosts, extracts exact ID across YouTube formats",
      500,
      (rng) => ({
        id: gens.videoId(rng),
        bareWord: rng.string("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-", 1, 20),
        evilHost: rng.pick([
          "evil-youtube.com",
          "youtube.com.evil.com",
          "youtu.be.attacker.org",
          "notyoutube.com",
          "example.com",
        ]),
      }),
      noShrink,
      ({ id, bareWord, evilHost }) => {
        // Bare words (including 11-char words like "Cheerleader") MUST return null
        assert.equal(videoIdFromLink("Cheerleader"), null);
        assert.equal(videoIdFromLink(bareWord), null);

        // Untrusted hosts MUST return null
        assert.equal(videoIdFromLink(`https://${evilHost}/watch?v=${id}`), null);
        assert.equal(videoIdFromLink(`https://${evilHost}/${id}`), null);

        // Valid YouTube / YouTube Music formats
        const variants = [
          `https://youtu.be/${id}`,
          `youtu.be/${id}?si=abc123`,
          `https://www.youtube.com/watch?v=${id}&list=PL123`,
          `https://music.youtube.com/watch?v=${id}`,
          `https://m.youtube.com/watch?v=${id}`,
          `https://youtube-nocookie.com/embed/${id}`,
          `https://www.youtube.com/shorts/${id}`,
          `https://www.youtube.com/live/${id}`,
          `  music.youtube.com/watch?v=${id}  `,
        ];
        for (const link of variants) {
          assert.equal(videoIdFromLink(link), id, `failed to extract ${id} from ${link}`);
        }
      },
    );
  });
});
