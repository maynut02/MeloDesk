import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";
import {
  canCommitMiniBackdrop,
  nextMiniPhaseAfterPrewarm,
  type MiniRevealPhase,
} from "@/mini/MiniApp";

describe("MiniApp cloaked prewarm & zero-bare-blur reveal state machine", () => {
  test("nextMiniPhaseAfterPrewarm primes opacity:0 for animated fade and keeps shown for reduced motion", () => {
    assert.equal(nextMiniPhaseAfterPrewarm(false), "primed");
    assert.equal(nextMiniPhaseAfterPrewarm(true), "shown");
  });

  test("canCommitMiniBackdrop permits WinRT blur commit strictly when phase === 'shown' and not exiting", () => {
    const phases: readonly MiniRevealPhase[] = ["prewarm", "primed", "shown", "exiting"];
    for (const phase of phases) {
      for (const exiting of [false, true]) {
        assert.equal(
          canCommitMiniBackdrop(phase, exiting),
          phase === "shown" && !exiting,
          `unexpected commit allowance for phase=${phase}, exiting=${exiting}`,
        );
      }
    }
  });

  test("MiniPill & MiniQueue CSS define cloaked prewarm/primed states and synchronized blur alpha-handoff", () => {
    const repoRoot = process.env.MELODESK_REPO_ROOT ?? process.cwd();
    const pillCss = fs.readFileSync(path.join(repoRoot, "src", "mini", "MiniPill.module.css"), "utf8");
    assert.match(pillCss, /\.stage\[data-phase="prewarm"\]\s+\.shell\s*\{[^}]*opacity:\s*1;[^}]*transition:\s*none;/s);
    assert.match(pillCss, /\.stage\[data-phase="primed"\]\s+\.shell\s*\{[^}]*opacity:\s*0;[^}]*transition:\s*none;/s);
    assert.match(pillCss, /\.stage\[data-phase="shown"\]\s+\.shell\s*\{[^}]*opacity:\s*1;[^}]*transition:\s*opacity\s+220ms/s);
    assert.match(pillCss, /\.stage\[data-phase="exiting"\]\s+\.shell\s*\{[^}]*opacity:\s*0;[^}]*transition:\s*opacity\s+180ms/s);
    assert.match(pillCss, /\.stage\[data-reduced-motion\]\s+\.shell\s*\{[^}]*transition:\s*none;/s);
    // Alpha-handoff: native blur transparency MUST be gated on [data-blur-live], never raw .stage
    assert.match(pillCss, /:root\[data-native-blur\]\s+\.stage\[data-blur-live\]\s*\{[^}]*--pill-bg:[^}]*\/\s*0\.66/s);
    assert.doesNotMatch(pillCss, /:root\[data-native-blur\]\s+\.stage\s*\{[^}]*\/\s*0\.66/s);

    const queueCss = fs.readFileSync(path.join(repoRoot, "src", "mini", "MiniQueue.module.css"), "utf8");
    assert.match(queueCss, /:root\[data-native-blur\]\s+\.queuePanel\[data-blur-live\]\s*\{[^}]*--panel-bg:[^}]*\/\s*0\.66/s);
    assert.doesNotMatch(queueCss, /:root\[data-native-blur\]\s+\.stage\s*\{[^}]*\/\s*0\.66/s);
  });
});
